//! Times the toolkit headless on a chat-like screen: 200 messages in a scrollable above a
//! composer, beside a sidebar of a pick list and buttons, over the system fonts. Each frame builds the view,
//! lays it out, records the scene and renders it on the CPU; presenting is not timed.
//!
//! cargo run --release -p duydas-toolkit --example ui_bench [-- --access]
//!
//! With `--access`, each frame also builds the tree for assistive technology (ADR 0042), as
//! once a screen reader has asked for it.

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::time::{Duration, Instant};

use duydas_render::{Canvas, Renderer, Scene};
use duydas_sys::window;
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    button, column, container, pick_list, row, scrollable, text, text_editor, vertical_rule,
};
use duydas_toolkit::{App, AppCx, Element, Fonts, Length, Theme, UserInterface};

const SAMPLES: [&str; 4] = [
    "Yarın İstanbul'daki toplantıya ılık bir çay ve şişli bir dosyayla geliyorum; sunum hazır, \
     yalnızca son grafiği güncellemem gerekiyor.",
    "明日の会議は十時からです。資料は共有フォルダに置いておきますので、事前に目を通してください。",
    "Pushed the fix: the scroll offset now snaps to whole pixels once, so drawing and hit \
     testing agree at every scale.",
    "Iğdır'dan Ünye'ye: ÇĞİÖŞÜ çğıöşü — 東京 → İzmir, ok?",
];
const MESSAGES: usize = 200;
/// The pick list's options: its menu shows eight and scrolls.
const CHANNELS: [&str; 12] = [
    "genel",
    "duyurular",
    "yardım",
    "rastgele",
    "müzik",
    "oyun",
    "kod",
    "tasarım",
    "çeviri",
    "日本語",
    "etkinlik",
    "arşiv",
];
const ROUNDS: usize = 60;

/// Every message is distinct, as in a real history: no paragraph is shared with another.
struct Chat {
    messages: Vec<String>,
    composer: Content,
    channel: &'static str,
}

#[derive(Debug, Clone)]
enum Msg {
    Pick,
    Edit(Action),
    Channel(&'static str),
}

impl App for Chat {
    type Message = Msg;

    fn update(&mut self, message: Msg, _: &mut AppCx<'_, Msg>) {
        match message {
            Msg::Edit(action) => self.composer.perform(action),
            Msg::Channel(channel) => self.channel = channel,
            Msg::Pick => {}
        }
    }

    fn view(&self) -> Element<'_, Msg> {
        let theme = Theme::DARK;
        let channels = pick_list(&CHANNELS, Some(self.channel), Msg::Channel).width(Length::Fill);
        let sidebar = column(std::iter::once(channels.into()).chain((0..8).map(|i| {
            button(text(SAMPLES[i % 4].split(' ').next().unwrap_or_default()))
                .width(Length::Fill)
                .on_press(Msg::Pick)
                .into()
        })))
        .spacing(4.0)
        .padding(16.0)
        .width(240.0);
        let history = scrollable(
            column((0..self.messages.len()).map(|i| {
                container(text(self.messages[i].as_str()))
                    .padding(8.0)
                    .width(Length::Fill)
                    .background(theme.surface)
                    .into()
            }))
            .spacing(4.0)
            .padding(16.0)
            .width(Length::Fill),
        );
        let composer = container(
            text_editor(&self.composer)
                .on_action(Msg::Edit)
                .max_height(240.0),
        )
        .padding(16.0)
        .width(Length::Fill);
        let conversation = column([history.into(), composer.into()]).width(Length::Fill);
        row([sidebar.into(), vertical_rule().into(), conversation.into()]).into()
    }
}

fn chat() -> Chat {
    Chat {
        messages: (0..MESSAGES)
            .map(|i| format!("{i}: {}", SAMPLES[i % SAMPLES.len()]))
            .collect(),
        composer: Content::new(),
        channel: CHANNELS[0],
    }
}

struct Bench {
    ui: UserInterface<Chat>,
    renderer: Renderer,
    canvas: Canvas,
    scene: Scene,
}

impl Bench {
    fn frame(&mut self) -> Duration {
        let start = Instant::now();
        self.ui.draw(&mut self.scene);
        drop(self.ui.take_access_tree());
        self.renderer
            .render(&mut self.scene, &mut self.canvas, Theme::DARK.background);
        start.elapsed()
    }
}

fn stats(label: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    println!(
        "  {label:<34} p50 {:>9.1?}  p95 {:>9.1?}  max {:>9.1?}",
        at(0.5),
        at(0.95),
        at(1.0)
    );
}

fn run(fonts: &Fonts, scale: f32) {
    let (w, h) = ((1100.0 * scale) as u32, (720.0 * scale) as u32);
    let Some(canvas) = Canvas::new(w, h, Theme::DARK.background) else {
        println!("no canvas at {w}x{h}");
        return;
    };
    let mut b = Bench {
        ui: UserInterface::new(chat(), fonts.clone(), (w, h), scale),
        renderer: Renderer::new(),
        canvas,
        scene: Scene::new(),
    };
    let access = std::env::args().any(|arg| arg == "--access");
    if access {
        b.ui.event(window::Event::Access(duydas_sys::access::Event::Activated));
    }
    let with = if access { ", with the access tree" } else { "" };
    println!("{scale}x ({w}x{h}), {MESSAGES} messages{with}:");
    let first = b.frame();
    println!("  {:<34} {first:>9.1?}", "first frame (cold caches)");

    let idle: Vec<Duration> = (0..ROUNDS).map(|_| b.frame()).collect();
    stats("unchanged frame", idle);

    let mut hover = Vec::new();
    for i in 0..ROUNDS * 10 {
        let y = (40 + (i % 8) * 20) as i32;
        let start = Instant::now();
        b.ui.event(window::Event::PointerMoved {
            x: (60.0 * scale) as i32,
            y: (y as f32 * scale) as i32,
        });
        hover.push(start.elapsed());
    }
    stats("pointer move (no frame)", hover);

    let mut scroll = Vec::new();
    let x = (600.0 * scale) as i32;
    let y = (300.0 * scale) as i32;
    for _ in 0..ROUNDS {
        let start = Instant::now();
        b.ui.event(window::Event::Wheel {
            dx: 0.0,
            dy: -0.5,
            x,
            y,
        });
        scroll.push(start.elapsed() + b.frame());
    }
    stats("wheel event + frame", scroll);

    // A draft of four sample messages, about 300 characters on several lines, then a key a
    // frame: every key shapes the draft again.
    b.ui.event(window::Event::PointerButton {
        button: window::PointerButton::Left,
        pressed: true,
        x: (600.0 * scale) as i32,
        y: h as i32 - (40.0 * scale) as i32,
    });
    b.ui.event(window::Event::PointerButton {
        button: window::PointerButton::Left,
        pressed: false,
        x: (600.0 * scale) as i32,
        y: h as i32 - (40.0 * scale) as i32,
    });
    if !b.ui.ime_allowed() {
        println!("  the composer did not take focus");
        return;
    }
    b.ui.update(Msg::Edit(Action::Insert(SAMPLES.join("\n"))));
    b.frame();
    let mut typing = Vec::new();
    for i in 0..ROUNDS {
        let start = Instant::now();
        b.ui.event(window::Event::Char(if i % 6 == 5 { ' ' } else { 'a' }));
        typing.push(start.elapsed() + b.frame());
    }
    stats("keystroke + frame (300-char draft)", typing);

    // The pick list's menu open over the sidebar: a pointer move over it builds the view to
    // move the highlight, and a frame draws it.
    let at = |x: f32, y: f32| ((x * scale) as i32, (y * scale) as i32);
    let (px, py) = at(60.0, 30.0);
    for pressed in [true, false] {
        b.ui.event(window::Event::PointerButton {
            button: window::PointerButton::Left,
            pressed,
            x: px,
            y: py,
        });
    }
    b.frame();
    let mut menu = Vec::new();
    for i in 0..ROUNDS {
        // The first two rows' middles in turn: every move changes the highlight.
        let (x, y) = at(80.0, 78.0 + (i % 2) as f32 * 38.5);
        let start = Instant::now();
        b.ui.event(window::Event::PointerMoved { x, y });
        menu.push(start.elapsed() + b.frame());
    }
    stats("pointer move over a menu + frame", menu);
    b.ui.event(window::Event::Key(window::KeyEvent {
        key: window::Key::Escape,
        scancode: 1,
        pressed: true,
        repeat: false,
        modifiers: window::Modifiers::default(),
    }));
    b.frame();

    let mut resize = Vec::new();
    for i in 0..ROUNDS / 3 {
        // A drag: every frame at a new width, so every paragraph wraps again.
        let width = w - ((i + 1) as f32 * 8.0 * scale) as u32;
        b.ui.event(window::Event::Resized { width, height: h });
        let Some(canvas) = Canvas::new(width, h, Theme::DARK.background) else {
            return;
        };
        b.canvas = canvas;
        b.renderer.invalidate();
        resize.push(b.frame());
    }
    stats("resize (relayout + full repaint)", resize);
    let s = b.ui.stats();
    println!(
        "  views built {}, paragraphs shaped {}, laid out {}, cache hits {}",
        s.views, s.text.shaped, s.text.laid_out, s.text.hits
    );
}

fn main() {
    let fonts = match Fonts::system() {
        Ok(fonts) => fonts,
        Err(error) => {
            println!("skipped: {error}");
            return;
        }
    };
    for scale in [1.0, 2.0] {
        run(&fonts, scale);
    }
}
