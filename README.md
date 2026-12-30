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

Duydaş is a desktop app for community chat and voice. The goals are a fast start, a small memory footprint, the same behaviour on Windows, macOS and Linux, and privacy as a requirement rather than a setting. The server is in this repository, for you to host yourself.

The project is in **Phase 4 (voice beta)**. You can host a server and chat with others in its channels, by text and in calls. Calls are new, and have not been tried on the internet between real homes yet. There are no releases yet, so you build both the app and the server from source. Whoever runs the server makes the first account on the command line; after that, those whose role allows it make channels and invite people in the app. Under [ADR 0021](docs/adr/0021-in-house-implementation.md), Duydaş builds its own platform, rendering, text and UI layers. The app already runs on them, without any third-party crates. Only three libraries come from outside, all as source code kept in the repository: the Opus codec, Mbed TLS for cryptography, and the part of libsodium that hashes passwords on the server. See [the architecture overview](docs/architecture.md) for what comes next.

### Features

In the desktop app:

- Signing in to a server you or someone you know hosts, or making an account there. The next start goes on with the session, which is kept in your system's store for secrets ([ADR 0079](docs/adr/0079-signing-in.md)).
- Channels with their history, and messages that arrive as they are written, each with its time ([ADR 0082](docs/adr/0082-when-a-message-was-written.md)). The app opens with the last messages, also without a network, and sends what you wrote once the connection is back ([ADR 0081](docs/adr/0081-channels-in-the-app.md)).
- Replying to a message: the reply shows what it answers and leads there ([ADR 0099](docs/adr/0099-replies-in-the-app.md)).
- Reacting to a message with one of twelve emoji ([ADR 0104](docs/adr/0104-reactions-in-the-app.md)).
- Sending files with a message, up to ten at once, chosen in the system's dialog or dropped on the window, and saving the ones that others sent ([ADR 0108](docs/adr/0108-files-in-the-app.md), [ADR 0109](docs/adr/0109-files-dropped-on-the-window.md)). PNG pictures are shown right in the conversation ([ADR 0110](docs/adr/0110-pictures-in-the-conversation.md)).
- Calls: each channel can have one. You see who is there before you join, and who speaks once you are in. You can mute yourself, and choose your microphone and speakers ([ADR 0117](docs/adr/0117-calls-in-the-app.md)). With push-to-talk the others hear you only while you hold a key, also while you use another program ([ADR 0118](docs/adr/0118-push-to-talk.md)). Each person has a volume of their own, which only you hear ([ADR 0119](docs/adr/0119-a-volume-for-each-person.md)). In a network that blocks UDP, calls go over the same web address as the rest ([ADR 0120](docs/adr/0120-voice-without-udp.md)).
- Searching the messages of one channel or all of yours, also in Turkish and Japanese ([ADR 0112](docs/adr/0112-searching-messages.md), [ADR 0113](docs/adr/0113-searching-in-the-app.md)).
- Notices of new messages in all your channels while you are in another window. You choose whether they show names and text, only how many there are, or nothing ([ADR 0111](docs/adr/0111-notices-of-new-messages.md)). On macOS there is only the number at the Dock icon so far.
- Making channels, adding people to them, and inviting others with a code, for those whose role allows it ([ADR 0089](docs/adr/0089-running-the-server-in-the-app.md)).
- Roles that say who may do what: those who may can give and take them, and administrators make and change them ([ADR 0090](docs/adr/0090-roles-in-the-app.md)).
- Deleting your own messages. Those whose role allows it can delete others' messages, remove or ban people, and read the record of who did what ([ADR 0093](docs/adr/0093-moderation-in-the-app.md)).
- Two-step sign-in with an authenticator app, which reads its key from a QR code, and recovery codes for when the phone is gone ([ADR 0095](docs/adr/0095-two-step-sign-in-in-the-app.md), [ADR 0096](docs/adr/0096-the-key-as-a-qr-code.md)). Changing the password signs out all your other devices ([ADR 0097](docs/adr/0097-changing-the-password-in-the-app.md)).
- A fast start and little memory: on Windows 11, the first frame came 28 ms after launch in December 2026 (median of 11 runs on a quiet computer), the app uses 7.0 MB of private memory, and its executable is 1.9 MB ([measurements](docs/performance.md)).
- A quiet main screen: your channels on the left, messages grouped by who wrote them, and all settings on a page of their own ([ADR 0121](docs/adr/0121-a-calmer-main-screen.md)).
- Light and dark colors that follow the system's setting, also while the app runs.
- English, Turkish and Japanese UI. The app starts in the first supported language from your system settings, falling back to English. The settings switch the language at once, and the next start keeps your choice.
- Locale-aware numbers, dates and Turkish casing (`istanbul` → `İSTANBUL`), from our own Fluent-syntax parser and hand-written CLDR rules.
- A composer that does not send on Enter while an IME composition is in progress, so Enter can confirm Japanese input. Testing with real input methods is still pending ([ADR 0015](docs/adr/0015-spike-text-and-ime.md)).
- Screen reader support on Windows, macOS and Linux: Narrator, NVDA and other UI Automation clients, VoiceOver, and Orca can read the headings, controls, composer text and message history, and write, send and change the language ([ADR 0042](docs/adr/0042-accessibility.md)). It has been tested through UI Automation, NSAccessibility and AT-SPI, not yet by listening with a screen reader.
- UI code refers to messages through keys generated from the English source, so a typo doesn't compile. CI checks that every locale has every message and flags string literals passed straight to UI functions.

The in-house components underneath, each with its own tests:

- `duydas-sys`: a window layer for Windows (Win32), Linux (Wayland and X11) and macOS (Cocoa) with keyboard and IME input, clipboard, DPI scaling, and presentation of only the changed areas. On Windows 11 its example shows the first frame 14 ms after `main` (median of 21 runs). The Linux and macOS backends' tests run real windows in CI ([ADR 0035](docs/adr/0035-x11-backend.md), [ADR 0036](docs/adr/0036-wayland-backend.md), [ADR 0037](docs/adr/0037-cocoa-backend.md)). It also records and plays audio, through WASAPI on Windows, CoreAudio on macOS and the sound server (PipeWire or PulseAudio) on Linux, at 48 kHz in the format voice will use, and follows the default device as it changes ([ADR 0043](docs/adr/0043-audio-io.md)). It also holds the Opus codec: libopus as released, compiled by the crate's own build script with the platform's C compiler, with SIMD where the CPU has it. Its decoder recovers a lost frame from the next packet's in-band FEC, much closer to what the decoder gives with no loss than concealment gets ([ADR 0045](docs/adr/0045-opus-codec.md)). The cryptography is here too: Mbed TLS as released, built the same way, with little more than what Duydaş calls compiled in. For voice that is HMAC-SHA-1, AES in counter mode, AES-GCM and random bytes, which SRTP and STUN need ([ADR 0049](docs/adr/0049-cryptography-library.md)), and DTLS 1.2 with P-256 certificates for the handshake that agrees the keys ([ADR 0053](docs/adr/0053-dtls-srtp.md)). For the connection to the server it is TLS 1.3 ([ADR 0061](docs/adr/0061-tls.md)).
- `duydas-render`: a CPU renderer that repaints only what changed and scrolls by moving pixels. In a headless replay of scrolling through 10,000 messages, p99 frame time is 1.5 ms at 1× and 2.5 ms at 2× (median of five runs; the budget is 16.7 ms). The replay draws text with placeholder glyphs.
- `duydas-text`: Unicode 18.0 grapheme clusters, word boundaries and line breaking with Japanese rules. It passes all 853 grapheme, 1,944 word and 19,346 line break cases of Unicode's conformance tests. It also parses TrueType and CFF fonts and rasterizes their glyphs: all 2,051,134 glyphs of the 415 font faces on the development machine load without an error. Text shaping (ligatures, kerning, mark placement) and font fallback come out the same as HarfBuzz's in all 275,310 comparison runs over 437 font faces, for left-to-right scripts such as Latin, Greek, Cyrillic, Japanese and Korean. Bidirectional text (Unicode's algorithm, passing all of its conformance tests) and right-to-left shaping follow: Hebrew and other right-to-left runs match HarfBuzz too in the same comparison, apart from two documented corner cases ([ADR 0028](docs/adr/0028-bidi-and-right-to-left-shaping.md)); Arabic still needs its own shaper. Paragraph layout puts it together: it wraps text to a width, reorders mixed-direction lines, and places the caret and selection ([ADR 0029](docs/adr/0029-paragraph-layout.md)). Rasterized glyphs are kept in a cache with a memory budget: in a benchmark of 50 chat messages (four samples repeated), looking up every glyph takes under 1 ms with an empty cache and about 60 µs from the cache ([ADR 0030](docs/adr/0030-glyph-cache.md)).
- `duydas-toolkit`: the UI toolkit that puts these together: layout, buttons, scrolling, keyboard focus and input-method routing, with the same update and view structure as the app ([ADR 0031](docs/adr/0031-ui-core.md)). An idle window does no work. With 200 messages in a scrolling history, a frame where nothing changed takes about 0.8 ms and a scroll step about 1 ms.
- `duydas-voice`: RTP and RTCP packets for voice, which can be encrypted and authenticated with SRTP as WebRTC does it, and a jitter buffer that fits its delay to the network. Protecting or opening a voice packet takes about a microsecond with AES-GCM ([ADR 0050](docs/adr/0050-srtp.md)). The STUN messages of ICE's connectivity checks are read and written as in RFC 5769's test vectors, and a check with its answer takes about 7 µs ([ADR 0051](docs/adr/0051-stun-messages.md)). The ICE agent finds the path between a client and the SFU, through a NAT and over IPv6 or IPv4, and then keeps checking that the SFU still wants the traffic. On a simulated network with 20 ms of delay each way it connects in 90 ms, falls back from an IPv6 that drops everything to IPv4 in 630 ms, and gets through 20% loss each way ([ADR 0052](docs/adr/0052-ice-agent.md)). The DTLS-SRTP handshake then checks that the client and the SFU each present the certificate whose fingerprint the other was given, and agrees SRTP's keys in two round trips. For now it agrees AES-CM with HMAC-SHA-1, about 2.4 µs a packet. It gets through 30% loss each way, and comes to the same keys as OpenSSL in both roles ([ADR 0053](docs/adr/0053-dtls-srtp.md)). The transport carries STUN, DTLS and SRTP on one port, telling them apart by their first byte. On a simulated network with 20 ms each way a client and the SFU connect in 170 ms, and a test runs a call over real UDP sockets on the loopback interface ([ADR 0054](docs/adr/0054-transport.md)). In simulated calls with jitter, loss, delay spikes and clock drift, p95 latency stays at or under 100 ms in all but the harshest case ([ADR 0044](docs/adr/0044-voice-packets-and-jitter-buffer.md)). Noise suppression takes steady background noise such as fans, hum and hiss down by about 18 dB in the pauses, and leaves words within about 2 dB, for 0.3% of one core and 10 ms of delay ([ADR 0046](docs/adr/0046-noise-suppression.md)). Echo cancellation takes what the speakers play out of what the microphone hears: once settled, the echo comes down by 20 to 25 dB, and by 12 to 19 dB while the other side talks too, with no added delay ([ADR 0047](docs/adr/0047-echo-cancellation.md)). The noise suppressor then turns down what the canceller leaves, using the canceller's estimate of the echo: in simulated rooms the echo comes down by 34 to 38 dB in all, and by 16 to 18 dB from speakers driven into distortion; while both sides talk, the person at the microphone loses about 1 dB of their speech at most ([ADR 0048](docs/adr/0048-residual-echo-suppression.md)). The media pipeline puts these parts together for a call: the microphone's audio goes through echo cancellation and noise suppression into Opus and RTP, and each person's packets come out of their own jitter buffer and decoder, mixed for the speakers. With 20 ms on the network, voice reaches the other end's speakers 77 ms after the microphone, before what the devices add. Sending your own voice and playing five others' takes 3.3% of one core ([ADR 0055](docs/adr/0055-media-pipeline.md)).
- `duydas-client`: what the app needs from the network. It connects to a server, signs in, reads channels and their history, and keeps the session alive through lost answers and crashes ([ADR 0073](docs/adr/0073-the-clients-session.md)), in your system's store for secrets ([ADR 0074](docs/adr/0074-where-the-tokens-are-kept.md)). It gets new messages as they are written, and after a lost connection the ones it missed ([ADR 0075](docs/adr/0075-the-clients-live-connection.md)). Your own messages arrive once and in order, even if the connection breaks halfway ([ADR 0076](docs/adr/0076-the-outbox.md)). The last messages of each channel stay on your device in an encrypted file, and signing out makes it unreadable ([ADR 0077](docs/adr/0077-the-cache.md)). Its call engine runs a call over your audio devices and the network. One thread does the call's media and transport work, and the audio devices hand samples to it without locks. On Linux with virtual devices, 20 ms each way and 1% loss, a test sound comes out at the other end after 117 ms with PulseAudio and 121 ms with PipeWire (p95; the target is 150 ms). Through real speakers and a real microphone on a Windows 11 machine, it takes 141 ms (p95). With five people and you all speaking without a pause, the call takes 5 to 6% of one core, over the target of 4% ([ADR 0056](docs/adr/0056-call-engine.md)).
- `duydas-net`: the server's event loop, HTTP/1.1, WebSocket and TLS 1.3. One thread serves thousands of connections, and a client that is slow, silent or sends too much does not keep the others waiting. With 10,000 idle connections, a small message and its answer take about 57 µs on Windows 11 and 64 µs on Linux (median). A message to 1,000 connections reaches the last one in about 13 ms on Linux and 41 ms on Windows (p99) ([ADR 0058](docs/adr/0058-server-loop.md)). HTTP requests that can be read in more than one way are refused. The HTTP code has been tried with curl, directly and behind nginx ([ADR 0059](docs/adr/0059-http.md)). WebSocket passes the Autobahn test suite, except for compression, which it does not offer ([ADR 0060](docs/adr/0060-websocket.md)). The client's end of both HTTP and WebSocket is there too, and the app reaches its server through it ([ADR 0063](docs/adr/0063-net-client.md)). TLS works for clients and servers alike, and a server behind a reverse proxy can do without it ([ADR 0061](docs/adr/0061-tls.md)). A client can trust the certificates that the operating system trusts, including those you added to it ([ADR 0062](docs/adr/0062-system-trust.md)).
- `duydas-postgres`: a PostgreSQL client for the server. The password is never sent, and if one is set, a database that cannot prove it knows the password is refused. What people write goes to the database apart from the statements, so it cannot become part of one by mistake. A pool gives work to several connections without holding up the server and brings lost ones back. It can also bring the database's tables up to date with each new version. It is tested with PostgreSQL 15 and 19 ([ADR 0064](docs/adr/0064-postgresql.md), [ADR 0065](docs/adr/0065-pool-and-migrations.md)).

The server runs already ([guide](docs/self-hosting.md)): it has accounts and sessions, invites, roles, channels, messages and their history, and passes new messages on at once ([ADR 0067](docs/adr/0067-server-store.md), [ADR 0069](docs/adr/0069-accounts-and-sessions.md) to [ADR 0072](docs/adr/0072-the-servers-program.md)). It also passes on the voice in calls ([ADR 0114](docs/adr/0114-passing-voice-on.md), [ADR 0115](docs/adr/0115-calls.md)). Planned product features ([roadmap](docs/architecture.md#roadmap)): end-to-end encrypted direct messages; signed releases with verified updates.

### Requirements

- Stable Rust, selected by `rust-toolchain.toml`. The minimum supported version is 1.98.
- A C compiler, for the Opus codec, Mbed TLS and libsodium: Visual Studio's C++ build tools on Windows (Rust's MSVC toolchain needs them anyway), the Xcode Command Line Tools on macOS, or gcc or clang on Linux.
- Windows 10 version 1703 or later, macOS 11 or later, or a Linux desktop with Wayland or X11. The app draws on the CPU, so it needs no graphics driver.

### Installation

There are no releases yet. Build from source:

```sh
git clone https://github.com/IACBI/duydas.git
cd duydas
cargo build --release
```

### Usage

```sh
cargo run --release
```

To try the in-house components:

```sh
cargo run --release -p duydas-sys --example window                  # window, keyboard input and IME
cargo run --release -p duydas-render --example scroll -- --window   # scrolling benchmark in a window
```

Developer tasks:

```sh
cargo xtask i18n-check     # check translations and look for hardcoded UI text
cargo xtask perf           # measure startup time and memory of a release build
cargo xtask render-bench   # check the renderer against the scrolling budget
cargo xtask unicode-gen    # regenerate the Unicode tables and conformance data
```

`unicode-gen` downloads the Unicode Character Database with `curl` the first time it runs.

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

Duydaş, topluluklar için yazılı ve sesli sohbet sunan bir masaüstü uygulaması. Hedefimiz hızlı açılan, az bellek kullanan, Windows, macOS ve Linux'ta aynı şekilde çalışan bir uygulama. Gizlilik bizim için bir ayar değil, tasarımın temel gereksinimlerinden biri. Kendi altyapınızda barındırabileceğiniz sunucu da bu depoda.

Proje şu an **4. aşamada (sesli sohbetin beta sürümü)**. Kendi sunucunuzu kurup kanallarında başkalarıyla yazışabilir, sesli görüşebilirsiniz. Sesli görüşme yeni; internet üzerinden, gerçek ev bağlantıları arasında henüz denenmedi. Yayımlanmış bir sürüm olmadığından uygulamayı ve sunucuyu kaynak koddan derlemeniz gerekiyor. İlk hesabı sunucuyu işleten kişi komut satırından açıyor; sonrasında rolü izin verenler uygulamadan kanal açıp yeni kişiler davet edebiliyor. [ADR 0021](docs/adr/0021-in-house-implementation.md) doğrultusunda platform, çizim, metin ve arayüz katmanlarını kendimiz yazıyoruz. Uygulama artık bu katmanların üzerinde, üçüncü taraf hiçbir crate kullanmadan çalışıyor. Dışarıdan yalnızca üç kütüphane geliyor, üçü de kaynak koduyla depoda duruyor: Opus ses kodeği, kriptografi için Mbed TLS ve libsodium'un sunucuda parolaları özetleyen bölümü. Sırada ne olduğunu [mimari belgesinde](docs/architecture.md) bulabilirsiniz.

### Özellikler

Masaüstü uygulamasında:

- Kendinizin ya da bir tanıdığınızın barındırdığı sunucuya giriş yapabilir, orada hesap açabilirsiniz. Oturum, işletim sisteminizin parola deposunda saklanır ve uygulamayı yeniden açtığınızda kaldığı yerden sürer ([ADR 0079](docs/adr/0079-signing-in.md)).
- Kanallar, geçmişleri ve yazıldığı anda gelen mesajlar; her mesajın yanında saati görünür ([ADR 0082](docs/adr/0082-when-a-message-was-written.md)). Uygulama son mesajlarla açılır, bunun için ağ bağlantısı gerekmez. Bağlantı yokken yazdıklarınız, bağlantı gelince gönderilir ([ADR 0081](docs/adr/0081-channels-in-the-app.md)).
- Bir mesajı yanıtlayabilirsiniz: yanıtın üstünde hangi mesaja yazıldığı görünür, oradan o mesaja gidebilirsiniz ([ADR 0099](docs/adr/0099-replies-in-the-app.md)).
- Mesajlara on iki emojiden biriyle tepki verebilirsiniz ([ADR 0104](docs/adr/0104-reactions-in-the-app.md)).
- Bir mesajla birlikte en çok on dosya gönderebilir, başkalarının gönderdiği dosyaları kaydedebilirsiniz. Dosyaları sistemin penceresinden seçebilir ya da uygulamanın üzerine sürükleyip bırakabilirsiniz ([ADR 0108](docs/adr/0108-files-in-the-app.md), [ADR 0109](docs/adr/0109-files-dropped-on-the-window.md)). PNG resimler doğrudan sohbetin içinde görünür ([ADR 0110](docs/adr/0110-pictures-in-the-conversation.md)).
- Sesli görüşme: her kanalın bir görüşmesi olabilir. Katılmadan önce kimlerin orada olduğunu, görüşmede de kimin konuştuğunu görürsünüz. Kendi sesinizi kapatabilir, mikrofonunuzu ve hoparlörünüzü seçebilirsiniz ([ADR 0117](docs/adr/0117-calls-in-the-app.md)). Bas-konuşu seçerseniz diğerleri sizi yalnızca bir tuşu basılı tuttuğunuzda duyar; başka bir programdayken de çalışır ([ADR 0118](docs/adr/0118-push-to-talk.md)). Herkesin ses düzeyini ayrı ayrı ayarlayabilirsiniz, bu yalnızca kendi duyduğunuzu değiştirir ([ADR 0119](docs/adr/0119-a-volume-for-each-person.md)). UDP'yi engelleyen ağlarda ses, sunucunun web adresi üzerinden gidiyor ([ADR 0120](docs/adr/0120-voice-without-udp.md)).
- Tek bir kanalın ya da bütün kanallarınızın mesajlarında arama; Türkçe ve Japoncada da çalışır ([ADR 0112](docs/adr/0112-searching-messages.md), [ADR 0113](docs/adr/0113-searching-in-the-app.md)).
- Başka bir penceredeyken bütün kanallarınızdaki yeni mesajlar bildirilir. Bildirimler ad ve metni ya da yalnızca mesaj sayısını gösterebilir, tamamen de kapatılabilir ([ADR 0111](docs/adr/0111-notices-of-new-messages.md)). macOS'ta şimdilik yalnızca Dock simgesindeki sayı var.
- Rolü izin verenler kanal açabilir, kanallara kişi ekleyebilir ve kodla yeni kişiler davet edebilir ([ADR 0089](docs/adr/0089-running-the-server-in-the-app.md)).
- Kimin ne yapabileceğini roller belirler: izni olanlar rol verip geri alabilir, yöneticiler rol oluşturup değiştirebilir ([ADR 0090](docs/adr/0090-roles-in-the-app.md)).
- Kendi mesajlarınızı silebilirsiniz. Rolü izin verenler başkalarının mesajlarını da silebilir, kişileri çıkarabilir ya da yasaklayabilir ve kimin ne yaptığını gösteren kaydı okuyabilir ([ADR 0093](docs/adr/0093-moderation-in-the-app.md)).
- Doğrulama uygulamasıyla iki adımlı giriş: uygulama anahtarı QR koddan okur, telefon elinizde olmadığında kurtarma kodları işe yarar ([ADR 0095](docs/adr/0095-two-step-sign-in-in-the-app.md), [ADR 0096](docs/adr/0096-the-key-as-a-qr-code.md)). Parolanızı değiştirdiğinizde diğer bütün cihazlarınızın oturumu kapanır ([ADR 0097](docs/adr/0097-changing-the-password-in-the-app.md)).
- Hızlı açılış, az bellek: Windows 11'de ilk kare, Aralık 2026'da uygulama başlatıldıktan 28 ms sonra ekrana geldi (sakin bir bilgisayarda 11 çalıştırmanın ortancası). Uygulama 7,0 MB özel bellek kullanıyor, çalıştırılabilir dosyası 1,9 MB ([ölçümler](docs/performance.md)).
- Yalın bir ana ekran: solda kanallarınız, sağda yazan kişiye göre gruplanan mesajlar; bütün ayarlar ayrı bir sayfada ([ADR 0121](docs/adr/0121-a-calmer-main-screen.md)).
- Sistem ayarını izleyen açık ve koyu renkler; ayarı uygulama açıkken değiştirseniz de uyum sağlıyor.
- İngilizce, Türkçe ve Japonca arayüz. Uygulama, sistem ayarlarınızdaki dillerden desteklenen ilkiyle açılır; eşleşme yoksa İngilizce açılır. Ayarlardan dili değiştirdiğinizde arayüz hemen güncellenir, seçiminiz sonraki açılışta da geçerli olur.
- Kendi Fluent sözdizimi ayrıştırıcımız ve elle yazılmış CLDR kurallarıyla dile uygun sayılar, tarihler ve Türkçe büyük harf dönüşümü (`istanbul` → `İSTANBUL`).
- IME ile yazı girilirken Enter'a basıldığında mesajı göndermeyen, böylece Japonca girişin Enter ile onaylanmasına izin veren mesaj alanı. Gerçek giriş yöntemleriyle testi henüz yapılmadı ([ADR 0015](docs/adr/0015-spike-text-and-ime.md)).
- Windows, macOS ve Linux'ta ekran okuyucu desteği: Narrator, NVDA ve diğer UI Automation istemcileri, VoiceOver ve Orca başlıkları, denetimleri, mesaj alanındaki metni ve mesaj geçmişini okuyabiliyor; mesaj yazıp gönderebiliyor, dili değiştirebiliyor ([ADR 0042](docs/adr/0042-accessibility.md)). UI Automation, NSAccessibility ve AT-SPI üzerinden test edildi, ekran okuyucuyla dinleyerek henüz denenmedi.
- Arayüz kodu metinlere İngilizce kaynaktan üretilen anahtarlarla erişir; yanlış yazılmış bir anahtar derlenmez. CI her dilde her metnin bulunduğunu denetler ve arayüz işlevlerine doğrudan yazılan metinleri işaretler.

Altta çalışan, kendi yazdığımız bileşenler (her birinin kendi testleri var):

- `duydas-sys`: Windows (Win32), Linux (Wayland ve X11) ve macOS (Cocoa) için pencere katmanı. Klavye ve IME girişini, panoyu ve DPI ölçeklendirmesini destekler; ekranda yalnızca değişen bölgeleri günceller. Windows 11'de örnek uygulamanın ilk karesi, `main` başladıktan 14 ms sonra ekrana geliyor (21 çalıştırmanın ortancası). Linux ve macOS arka uçlarının testleri CI'da gerçek pencerelerle çalışıyor ([ADR 0035](docs/adr/0035-x11-backend.md), [ADR 0036](docs/adr/0036-wayland-backend.md), [ADR 0037](docs/adr/0037-cocoa-backend.md)). Windows'ta WASAPI, macOS'te CoreAudio, Linux'ta ses sunucusu (PipeWire ya da PulseAudio) üzerinden ses kaydedip çalabiliyor: sesli sohbetin kullanacağı 48 kHz biçimini kullanıyor ve varsayılan cihaz değiştiğinde ona geçiyor ([ADR 0043](docs/adr/0043-audio-io.md)). Opus ses kodeği de burada: yayımlandığı haliyle libopus'u, crate'in kendi derleme betiği platformun C derleyicisiyle derliyor ve işlemcide varsa SIMD komutlarını kullanıyor. Kaybolan bir kareyi sonraki paketin içindeki FEC verisinden kurtarıyor; sonuç, kayıpsız çözülen sese, kaybı gizlemeye çalışmaktan çok daha yakın çıkıyor ([ADR 0045](docs/adr/0045-opus-codec.md)). Kriptografi kütüphanesi de burada: yayımlandığı haliyle Mbed TLS, aynı şekilde derleniyor ve neredeyse yalnızca Duydaş'ın kullandığı kısımları içeriyor. Ses tarafında bunlar SRTP ve STUN için HMAC-SHA-1, CTR modunda AES, AES-GCM ve rastgele bayt üretimi ([ADR 0049](docs/adr/0049-cryptography-library.md)), anahtarları belirleyen el sıkışması için de DTLS 1.2 ve P-256 sertifikaları ([ADR 0053](docs/adr/0053-dtls-srtp.md)). Sunucuyla bağlantıyı ise TLS 1.3 koruyor ([ADR 0061](docs/adr/0061-tls.md)).
- `duydas-render`: yalnızca değişen yerleri yeniden çizen, kaydırırken pikselleri taşıyan CPU çizim motoru. 10.000 mesajlık bir listede kaydırmayı pencere açmadan tekrarlayan ölçümde p99 kare süresi 1× ölçekte 1,5 ms, 2× ölçekte 2,5 ms (beş denemenin ortancası; hedef 16,7 ms). Bu ölçümde metin temsili gliflerle çiziliyor.
- `duydas-text`: Unicode 18.0'a göre grafem kümelerini, sözcük sınırlarını ve Japonca satır bölme kurallarına göre satırın nerede bölünebileceğini bulur. Unicode'un uyumluluk testlerindeki 853 grafem, 1.944 sözcük ve 19.346 satır sonu örneğinin tamamını geçiyor. TrueType ve CFF yazı tiplerini okuyup glifleri çiziyor; geliştirme makinesindeki 415 yazı tipindeki 2.051.134 glifin hepsi hatasız yükleniyor. Metni şekillendiriyor (bitişik harfler, harf aralığı, aksan yerleşimi) ve her harf kümesi için yazı tipi listesinden uygun olanı seçiyor. Latin, Yunan, Kiril, Japon ve Kore yazıları gibi soldan sağa yazılan dillerde 437 yazı tipiyle yapılan 275.310 karşılaştırmanın hepsinde HarfBuzz ile aynı sonucu veriyor. Çift yönlü metni de destekliyor: Unicode'un algoritmasını uyguluyor ve uyumluluk testlerinin tamamını geçiyor. İbranice gibi sağdan sola yazılan metinler de aynı karşılaştırmada, belgelenmiş iki uç durum dışında ([ADR 0028](docs/adr/0028-bidi-and-right-to-left-shaping.md)), HarfBuzz ile aynı şekilde şekilleniyor; Arapça için ise ayrı bir şekillendirici gerekiyor. Paragraf düzeni bunları bir araya getiriyor: metni verilen genişliğe göre satırlara bölüyor, karışık yönlü satırları görüntülenecek sıraya diziyor, imleci ve seçimi yerleştiriyor ([ADR 0029](docs/adr/0029-paragraph-layout.md)). Çizilen glifler, bellek sınırı olan bir önbellekte tutuluyor: dört örnek mesajın tekrarlandığı 50 mesajlık bir ölçümde tüm glif maskelerini hazırlamak, önbellek boşken 1 milisaniyeden kısa, önbellekten ise yaklaşık 60 µs sürüyor ([ADR 0030](docs/adr/0030-glyph-cache.md)).
- `duydas-toolkit`: bunları bir araya getiren arayüz katmanı. Yerleşim, düğmeler, kaydırma, klavye odağı ve IME yönlendirmesi burada; uygulamayla aynı update/view yapısını kullanıyor ([ADR 0031](docs/adr/0031-ui-core.md)). Boşta bekleyen pencere hiç iş yapmıyor. Kaydırılan geçmişte 200 mesaj varken hiçbir şeyin değişmediği bir kare yaklaşık 0,8 ms, bir kaydırma adımı yaklaşık 1 ms sürüyor.
- `duydas-voice`: ses için RTP ve RTCP paketleri; bunlar WebRTC'deki gibi SRTP ile şifrelenip doğrulanabiliyor. Ayrıca gecikmesini ağa göre ayarlayan bir jitter tamponu var. Bir ses paketini AES-GCM ile şifrelemek ya da doğrulayıp çözmek yaklaşık bir mikrosaniye sürüyor ([ADR 0050](docs/adr/0050-srtp.md)). ICE'ın bağlantı denetimlerinde kullandığı STUN mesajları RFC 5769'un test vektörlerindeki gibi okunup yazılıyor; bir denetim ve yanıtı toplam yaklaşık 7 µs sürüyor ([ADR 0051](docs/adr/0051-stun-messages.md)). ICE ajanı, istemci NAT arkasında olsa bile istemciyle SFU arasındaki yolu IPv6 ya da IPv4 üzerinden buluyor; ardından SFU'nun trafiği hâlâ kabul ettiğini düzenli olarak denetliyor. Her yönde 20 ms gecikmeli benzetimli bir ağda 90 ms'de bağlanıyor, IPv6 hiç paket geçirmediğinde 630 ms'de IPv4'e geçiyor ve her yönde %20 paket kaybında da bağlantı kuruyor ([ADR 0052](docs/adr/0052-ice-agent.md)). Ardından DTLS-SRTP el sıkışması, iki tarafın da sertifikasını önceden bildirilen parmak iziyle doğruluyor ve SRTP anahtarlarını iki gidiş-dönüşte belirliyor. El sıkışma şimdilik AES-CM ve HMAC-SHA-1'de anlaşıyor; bu, paket başına yaklaşık 2,4 µs. Her yönde %30 paket kaybında da tamamlanıyor; iki rolde de OpenSSL'le aynı anahtarları üretiyor ([ADR 0053](docs/adr/0053-dtls-srtp.md)). Aktarım katmanı STUN, DTLS ve SRTP'yi tek bir port üzerinden taşıyor ve paketleri ilk baytlarına bakarak ayırıyor. Her yönde 20 ms gecikmeli benzetimli bir ağda istemci ile SFU 170 ms'de bağlanıyor; bir test de bir görüşmeyi loopback arayüzündeki gerçek UDP soketleri üzerinden yürütüyor ([ADR 0054](docs/adr/0054-transport.md)). Gecikme dalgalanması, paket kaybı, ani gecikme artışları ve saat kayması içeren benzetimli görüşmelerde p95 gecikme en zorlu durum dışında 100 ms'yi geçmiyor ([ADR 0044](docs/adr/0044-voice-packets-and-jitter-buffer.md)). Gürültü bastırıcı, vantilatör, şebeke uğultusu ve cızırtı gibi sürekli arka plan gürültüsünü konuşma aralarında yaklaşık 18 dB kısıyor; sözcüklerdeki kayıp 2 dB civarında kalıyor. Bunun bedeli bir çekirdeğin %0,3'ü ve 10 ms gecikme ([ADR 0046](docs/adr/0046-noise-suppression.md)). Yankı giderici, hoparlörden çıkan sesi mikrofonun kaydından çıkarıyor: birkaç saniyede kendini ayarladıktan sonra yankıyı 20-25 dB kısıyor, karşı taraf da konuşurken 12-19 dB kısmayı sürdürüyor ve gecikme eklemiyor ([ADR 0047](docs/adr/0047-echo-cancellation.md)). Gürültü bastırıcı da yankı gidericinin yankı tahminini kullanarak geride kalan yankıyı kısıyor: benzetimli odalarda yankı toplamda 34-38 dB, hoparlör sesi bozacak kadar zorlandığında 16-18 dB azalıyor; iki taraf aynı anda konuşurken mikrofondaki konuşmanın kaybı en fazla 1 dB civarında ([ADR 0048](docs/adr/0048-residual-echo-suppression.md)). Medya hattı bu parçaları bir görüşmede birleştiriyor: mikrofonun sesi yankı giderici ve gürültü bastırıcıdan geçtikten sonra Opus ile kodlanıp RTP paketlerine yerleştiriliyor; her konuşmacının paketleri de kendi jitter tamponundan ve kod çözücüsünden geçip karıştırılarak hoparlöre veriliyor. Ağda 20 ms gecikme varken ses, aygıtların eklediği süre hariç, mikrofondan 77 ms sonra karşı tarafın hoparlöründe. Kendi sesini gönderip beş kişinin sesini çalmak bir çekirdeğin %3,3'ünü harcıyor ([ADR 0055](docs/adr/0055-media-pipeline.md)).
- `duydas-client`: uygulamanın ağla ilgili işlerini üstleniyor. Sunucuya bağlanıp giriş yapıyor, kanalları ve geçmişlerini okuyor. Yanıt yolda kaybolsa ya da program çökse bile oturumu açık tutuyor ([ADR 0073](docs/adr/0073-the-clients-session.md)). Oturum anahtarını işletim sisteminin parola deposunda saklıyor ([ADR 0074](docs/adr/0074-where-the-tokens-are-kept.md)). Yeni mesajları yazıldıkları anda alıyor; bağlantı koparsa kaçırdıklarını geri gelince tamamlıyor ([ADR 0075](docs/adr/0075-the-clients-live-connection.md)). Yazdığınız mesajlar, bağlantı tam gönderirken kopsa bile sunucuya bir kez ve sırasıyla yazılıyor ([ADR 0076](docs/adr/0076-the-outbox.md)). Kanalların son mesajlarını cihazınızda şifreli bir dosyada tutuyor; oturumu kapattığınızda bu dosya artık okunamıyor ([ADR 0077](docs/adr/0077-the-cache.md)). İçindeki sesli görüşme motoru, görüşmeyi ses aygıtlarınız ve ağ üzerinden yürütüyor. Görüşmenin medya ve aktarım işini tek bir iş parçacığı yapıyor; ses aygıtları örnekleri ona kilit kullanmadan aktarıyor. Linux'ta sanal aygıtlarla, her yönde 20 ms gecikme ve %1 paket kaybı varken bir deneme sesi karşı tarafta PulseAudio ile 117 ms, PipeWire ile 121 ms sonra duyuluyor (p95; hedef 150 ms). Windows 11 yüklü bir makinede, gerçek hoparlör ve mikrofonla bu süre 141 ms (p95). Beş kişiyle birlikte hiç ara vermeden konuştuğunuzda görüşme bir çekirdeğin %5-6'sını harcıyor, yani %4'lük hedefi aşıyor ([ADR 0056](docs/adr/0056-call-engine.md)).
- `duydas-net`: sunucunun olay döngüsü, HTTP/1.1, WebSocket ve TLS 1.3 desteği. Tek bir iş parçacığı binlerce bağlantıya hizmet veriyor; yavaş, sessiz ya da aşırı veri gönderen bir istemci diğerlerini bekletmiyor. Boşta 10.000 bağlantı varken küçük bir mesajın gidip gelmesi Windows 11'de yaklaşık 57 µs, Linux'ta 64 µs sürüyor (ortanca). 1.000 bağlantıya gönderilen bir mesajın sonuncusuna ulaşması Linux'ta yaklaşık 13 ms, Windows'ta 41 ms sürüyor (p99) ([ADR 0058](docs/adr/0058-server-loop.md)). Birden fazla şekilde yorumlanabilecek HTTP istekleri reddediliyor. HTTP kısmı curl ile hem doğrudan hem de nginx arkasında denendi ([ADR 0059](docs/adr/0059-http.md)). WebSocket kısmı, sunmadığı sıkıştırma dışında Autobahn testlerinin tamamından geçiyor ([ADR 0060](docs/adr/0060-websocket.md)). HTTP ve WebSocket'in istemci tarafı da hazır; uygulama, sunucuyla bunun üzerinden konuşuyor ([ADR 0063](docs/adr/0063-net-client.md)). TLS hem istemci hem sunucu tarafında çalışıyor; ters vekil sunucu (reverse proxy) arkasındaki bir sunucu TLS olmadan da çalışabiliyor ([ADR 0061](docs/adr/0061-tls.md)). İstemci, işletim sisteminin güvendiği sertifikalara güvenebiliyor; sisteme kendi eklediğiniz sertifikalar da buna dahil ([ADR 0062](docs/adr/0062-system-trust.md)).
- `duydas-postgres`: sunucunun PostgreSQL istemcisi. Parola hiç gönderilmiyor; parola ayarlıysa, onu bildiğini kanıtlayamayan bir veritabanına bağlanılmıyor. Kullanıcıların yazdıkları veritabanına sorgulardan ayrı gidiyor, bu yüzden yanlışlıkla bir sorgunun parçası olamıyor. Bağlantı havuzu, işleri sunucuyu bekletmeden birden çok bağlantıya dağıtıyor ve kopan bağlantıları kendisi yeniliyor. Veritabanı tablolarını her yeni sürümde güncelleyecek altyapı da hazır. PostgreSQL 15 ve 19 ile test ediliyor ([ADR 0064](docs/adr/0064-postgresql.md), [ADR 0065](docs/adr/0065-pool-and-migrations.md)).

Sunucu artık çalışıyor ([kurulum rehberi](docs/self-hosting.md)): hesapları, oturumları, davetleri, rolleri, kanalları, mesajları ve geçmişlerini tutuyor, yeni mesajları anında iletiyor ([ADR 0067](docs/adr/0067-server-store.md), [ADR 0069](docs/adr/0069-accounts-and-sessions.md)–[ADR 0072](docs/adr/0072-the-servers-program.md)). Görüşmelerdeki sesi de o dağıtıyor ([ADR 0114](docs/adr/0114-passing-voice-on.md), [ADR 0115](docs/adr/0115-calls.md)). Planlanan özellikler ([yol haritası](docs/architecture.md#roadmap)): uçtan uca şifreli özel mesajlar; imzalı sürümler ve doğrulanan güncellemeler.

### Gereksinimler

- Rust'ın kararlı (stable) kanalı; `rust-toolchain.toml` bunu seçer. Desteklenen en düşük sürüm 1.98.
- Opus kodeği, Mbed TLS ve libsodium için bir C derleyicisi: Windows'ta Visual Studio'nun C++ derleme araçları (Rust'ın MSVC araç zinciri bunları zaten istiyor), macOS'te Xcode Command Line Tools, Linux'ta gcc ya da clang.
- Windows 10 sürüm 1703 veya sonrası, macOS 11 veya sonrası ya da Wayland veya X11 kullanan bir Linux masaüstü. Uygulama işlemciyle çizdiği için ekran kartı sürücüsü gerekmez.

### Kurulum

Henüz yayımlanmış bir sürüm yok. Kaynaktan derleyin:

```sh
git clone https://github.com/IACBI/duydas.git
cd duydas
cargo build --release
```

### Kullanım

```sh
cargo run --release
```

Kendi yazdığımız bileşenleri denemek için:

```sh
cargo run --release -p duydas-sys --example window                  # pencere, klavye girişi ve IME
cargo run --release -p duydas-render --example scroll -- --window   # kaydırma ölçümü bir pencerede
```

Geliştirici komutları:

```sh
cargo xtask i18n-check     # çevirileri denetle, koda gömülü arayüz metinlerini ara
cargo xtask perf           # sürüm derlemesinin açılış süresini ve bellek kullanımını ölç
cargo xtask render-bench   # çizim motorunu kaydırma hedefine karşı sına
cargo xtask unicode-gen    # Unicode tablolarını ve uyumluluk verisini yeniden üret
```

`unicode-gen`, ilk çalıştığında Unicode Karakter Veritabanı'nı `curl` ile indirir.

### Katkı

Katkılara ve çevirilere açığız. Başlamak için [katkı rehberine](CONTRIBUTING.md), çeviri için [yerelleştirme rehberine](docs/i18n-guide.md) bakın. Güvenlik açıklarını [güvenlik politikasında](SECURITY.md) anlatılan özel kanaldan bildirin. Katılan herkes [davranış kurallarına](CODE_OF_CONDUCT.md) uyar.

### Lisans

[Apache Lisansı 2.0](LICENSE) ile lisanslanmıştır. `crates/duydas-text` içindeki Unicode verisi Unicode License v3 ile kullanılıyor; ayrıntılar [NOTICE](NOTICE) dosyasında. Projenin kurucusu 𝓐.𝓒.𝓑.

[⬆ Başa Dön](#top)
