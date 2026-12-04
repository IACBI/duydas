//! Times the virtual list headless on ADR 0018's script: a history of 10,000 messages, scrolled
//! up at 2,400 px/s, a jump to the oldest message, more scrolling with pages of 50 older
//! messages added as the start comes near, a jump to the newest, two resizes and more
//! scrolling. Every step is timed with its frame, which builds the view, lays it out, records
//! the scene and renders it on the CPU; presenting is not timed.
//!
//! cargo run --release -p duydas-toolkit --example list_bench

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::time::{Duration, Instant};

use duydas_render::{Canvas, Renderer, Scene};
use duydas_sys::window;
use duydas_toolkit::widgets::{Jump, container, text, virtual_list};
use duydas_toolkit::{App, AppCx, Element, Fonts, Length, Theme, UserInterface};

const SAMPLES: [&str; 4] = [
    "Yarın İstanbul'daki toplantıya ılık bir çay ve şişli bir dosyayla geliyorum; sunum hazır, \
     yalnızca son grafiği güncellemem gerekiyor.",
    "明日の会議は十時からです。資料は共有フォルダに置いておきますので、事前に目を通してください。",
    "Pushed the fix: the scroll offset now snaps to whole pixels once, so drawing and hit \
     testing agree at every scale.",
    "Iğdır'dan Ünye'ye: ÇĞİÖŞÜ çğıöşü — 東京 → İzmir, ok?",
];
const MESSAGES: u64 = 10_000;
const PAGE: u64 = 50;
/// 2,400 px/s at 60 frames a second, in wheel notches of 48 px.
const STEP: f32 = 40.0 / 48.0;
const FPS: usize = 60;
/// A frame over this long is a stall.
const STALL: Duration = Duration::from_millis(50);

struct History {
    messages: Vec<(u64, String)>,
    /// The id the next page of older messages counts down from.
    older: u64,
    jump: Option<(u64, Jump)>,
    prepends: usize,
}

#[derive(Debug, Clone)]
enum Msg {
    Older,
    Jump(Jump),
}

fn body(id: u64) -> String {
    let sample = SAMPLES[(id % 4) as usize];
    // One in twenty has a second paragraph.
    if id % 20 == 7 {
        format!("{id}: {sample}\n\n{}", SAMPLES[((id + 1) % 4) as usize])
    } else {
        format!("{id}: {sample}")
    }
}

impl App for History {
    type Message = Msg;

    fn update(&mut self, message: Msg, _: &mut AppCx<'_, Msg>) {
        match message {
            Msg::Older => {
                let page = (0..PAGE).map(|k| {
                    let id = self.older - PAGE + 1 + k;
                    (id, body(id))
                });
                self.messages.splice(0..0, page);
                self.older -= PAGE;
                self.prepends += 1;
            }
            Msg::Jump(jump) => {
                let revision = self.jump.map_or(1, |(r, _)| r + 1);
                self.jump = Some((revision, jump));
            }
        }
    }

    fn view(&self) -> Element<'_, Msg> {
        let surface = Theme::DARK.surface;
        let mut list = virtual_list(
            &self.messages,
            |(id, _)| *id,
            move |(_, body)| {
                container(text(body.as_str()))
                    .padding(8.0)
                    .width(Length::Fill)
                    .background(surface)
                    .into()
            },
        )
        .spacing(4.0)
        .padding(16.0)
        .estimate(56.0)
        // The history changes only by pages of older messages.
        .revision(self.prepends as u64)
        .follow_end(true)
        .on_reach_start(Msg::Older);
        if let Some((revision, jump)) = self.jump {
            list = list.jump(revision, jump);
        }
        list.into()
    }
}

struct Bench {
    ui: UserInterface<History>,
    renderer: Renderer,
    canvas: Canvas,
    scene: Scene,
    scale: f32,
}

impl Bench {
    fn frame(&mut self) -> Duration {
        let start = Instant::now();
        self.ui.draw(&mut self.scene);
        self.renderer
            .render(&mut self.scene, &mut self.canvas, Theme::DARK.background);
        start.elapsed()
    }

    /// Scrolls toward the oldest message for `frames` frames, each timed with its frame.
    fn scroll(&mut self, frames: usize, samples: &mut Vec<Duration>) {
        let (x, y) = ((450.0 * self.scale) as i32, (350.0 * self.scale) as i32);
        for _ in 0..frames {
            let start = Instant::now();
            self.ui.event(window::Event::Wheel {
                dx: 0.0,
                dy: STEP,
                x,
                y,
            });
            samples.push(start.elapsed() + self.frame());
        }
    }

    fn update(&mut self, message: Msg) -> Duration {
        let start = Instant::now();
        self.ui.update(message);
        start.elapsed() + self.frame()
    }

    fn resize(&mut self, width: f32, height: f32) -> Duration {
        let (w, h) = ((width * self.scale) as u32, (height * self.scale) as u32);
        let start = Instant::now();
        self.ui.event(window::Event::Resized {
            width: w,
            height: h,
        });
        if let Some(canvas) = Canvas::new(w, h, Theme::DARK.background) {
            self.canvas = canvas;
        }
        self.renderer.invalidate();
        start.elapsed() + self.frame()
    }
}

fn report(label: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    let stalls = samples.iter().filter(|&&s| s > STALL).count();
    println!(
        "  {label:<26} p50 {:>8.1?}  p95 {:>8.1?}  p99 {:>8.1?}  max {:>8.1?}  stalls {stalls}  ({} frames)",
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.0),
        samples.len()
    );
}

fn run(fonts: &Fonts, scale: f32) {
    let (w, h) = ((900.0 * scale) as u32, (700.0 * scale) as u32);
    let Some(canvas) = Canvas::new(w, h, Theme::DARK.background) else {
        println!("no canvas at {w}x{h}");
        return;
    };
    let history = History {
        messages: (0..MESSAGES)
            .map(|i| (1_000_000 + i, body(1_000_000 + i)))
            .collect(),
        older: 999_999,
        jump: None,
        prepends: 0,
    };
    let mut b = Bench {
        ui: UserInterface::new(history, fonts.clone(), (w, h), scale),
        renderer: Renderer::new(),
        canvas,
        scene: Scene::new(),
        scale,
    };
    println!("{scale}x ({w}x{h}), {MESSAGES} messages:");
    let first = b.frame();
    println!("  {:<26} {first:>8.1?}", "first frame (cold caches)");
    let idle: Vec<Duration> = (0..FPS).map(|_| b.frame()).collect();
    report("unchanged frame", idle);

    let mut scrolling = Vec::new();
    b.scroll(8 * FPS, &mut scrolling);
    let mut other = vec![b.update(Msg::Jump(Jump::start()))];
    // Near the oldest message: each approach adds a page of older ones.
    b.scroll(8 * FPS, &mut scrolling);
    other.push(b.update(Msg::Jump(Jump::end())));
    other.push(b.resize(600.0, 700.0));
    other.push(b.resize(1300.0, 700.0));
    b.scroll(4 * FPS, &mut scrolling);
    report("scroll step + frame", scrolling);
    report("jumps and resizes", other);
    let s = b.ui.stats();
    println!(
        "  pages prepended {}, views built {}, paragraphs shaped {}, laid out {}",
        b.ui.app().prepends,
        s.views,
        s.text.shaped,
        s.text.laid_out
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
