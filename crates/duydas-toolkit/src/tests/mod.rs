//! Toolkit tests, headless, on the box font: at 16 px a narrow character is 8 px wide, a wide
//! one 16 px and a space 4 px; lines are 1.5 em (24 px) tall.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use duydas_render::{Canvas, IRect, Renderer, Scene};
use duydas_sys::access::{Action as AccessAction, Event as AccessEvent, NodeId};
use duydas_sys::window::{self, Key, KeyEvent, Modifiers, PointerButton};
use duydas_text::font::Font;
use duydas_text::testing::boxes;

use crate::widgets::{
    ButtonStyle, ContainerStyle, Space, button, column, container, icon, pick_list, picture, row,
    scrollable, squares, text, vertical_rule, virtual_list, wrap,
};
use crate::*;

mod access;
mod editing;
mod fonts;
mod list;
mod popup;
mod touch;

#[derive(Debug, Clone, PartialEq)]
enum Msg {
    Press(u32),
    Ime(u32, String),
    Add,
    Exit,
    Edit(usize, editor::Action),
    Send,
    Pick(&'static str),
    Toggle(&'static str),
}

struct Harness<S> {
    state: S,
    view: for<'a> fn(&'a S) -> Element<'a, Msg>,
    update: fn(&mut S, &Msg),
    log: Vec<Msg>,
}

impl<S> App for Harness<S> {
    type Message = Msg;

    fn update(&mut self, message: Msg, cx: &mut AppCx<'_, Msg>) {
        if message == Msg::Exit {
            cx.exit();
        }
        if message == Msg::Toggle("announce") {
            cx.announce("hello");
        }
        if message == Msg::Toggle("copy") {
            cx.copy("first", |_| Msg::Exit);
            cx.copy("last", |is_there| {
                Msg::Press(if is_there { 10 } else { 11 })
            });
        }
        (self.update)(&mut self.state, &message);
        self.log.push(message);
    }

    fn view(&self) -> Element<'_, Msg> {
        (self.view)(&self.state)
    }
}

fn fonts() -> Fonts {
    let font = Font::from_data(boxes(), 0).expect("the box font parses");
    Fonts::new(vec![font], Vec::new())
}

fn ui<S>(state: S, view: for<'a> fn(&'a S) -> Element<'a, Msg>) -> UserInterface<Harness<S>> {
    ui_with(state, view, |_, _| {}, (400, 300), 1.0)
}

fn ui_with<S>(
    state: S,
    view: for<'a> fn(&'a S) -> Element<'a, Msg>,
    update: fn(&mut S, &Msg),
    size: (u32, u32),
    scale: f32,
) -> UserInterface<Harness<S>> {
    let app = Harness {
        state,
        view,
        update,
        log: Vec::new(),
    };
    UserInterface::new(app, fonts(), size, scale)
}

fn log<S>(ui: &UserInterface<Harness<S>>) -> &[Msg] {
    &ui.app().log
}

fn move_to<A: App>(ui: &mut UserInterface<A>, x: i32, y: i32) {
    ui.event(window::Event::PointerMoved { x, y });
}

fn button_event<A: App>(ui: &mut UserInterface<A>, pressed: bool, x: i32, y: i32) {
    ui.event(window::Event::PointerButton {
        button: PointerButton::Left,
        pressed,
        x,
        y,
    });
}

fn click<A: App>(ui: &mut UserInterface<A>, x: i32, y: i32) {
    move_to(ui, x, y);
    button_event(ui, true, x, y);
    button_event(ui, false, x, y);
}

fn key<A: App>(ui: &mut UserInterface<A>, key: Key, shift: bool) {
    for pressed in [true, false] {
        ui.event(window::Event::Key(KeyEvent {
            key,
            scancode: 0,
            pressed,
            repeat: false,
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
        }));
    }
}

fn wheel<A: App>(ui: &mut UserInterface<A>, x: i32, y: i32, notches: f32) {
    ui.event(window::Event::Wheel {
        dx: 0.0,
        dy: notches,
        x,
        y,
    });
}

/// Draws, after which the app hears what only the layout finds out.
fn frame<A: App>(ui: &mut UserInterface<A>) {
    ui.draw(&mut Scene::new());
}

fn label(content: &str) -> Element<'_, Msg> {
    text(content).size(16.0).into()
}

// Layout.

#[test]
fn rows_lay_out_fixed_and_shrinking_children_then_share_the_rest() {
    let mut ui = ui((), |_| {
        row([
            Space::new(50.0, 10.0).into(),
            label("abcd"),
            Space::new(Length::Fill, 10.0).into(),
            Space::new(Length::FillPortion(2), 10.0).into(),
        ])
        .spacing(10.0)
        .width(Length::Fill)
        .into()
    });
    let root = ui.layout_tree();
    let xs: Vec<(f32, f32)> = root
        .children()
        .iter()
        .map(|n| (n.bounds().x, n.bounds().width))
        .collect();
    // 400 - 3 gaps - 50 - 32 = 288, shared 1:2.
    assert_eq!(
        xs,
        [(0.0, 50.0), (60.0, 32.0), (102.0, 96.0), (208.0, 192.0)]
    );
    assert_eq!(root.size(), Size::new(400.0, 24.0));
}

#[test]
fn what_does_not_fit_in_a_line_goes_to_the_next() {
    let places = |width: f32| {
        let mut ui = ui(width, |width| {
            let sizes = [(60.0, 10.0), (50.0, 21.0), (80.0, 10.0), (300.0, 8.0)];
            let children = sizes.map(|(w, h)| Space::new(w, h).into());
            container(wrap(children).spacing(10.0)).width(*width).into()
        });
        let root = ui.layout_tree();
        let lines = &root.children()[0];
        let place = |node: &Node| (node.bounds().x, node.bounds().y, node.size().width);
        let places: Vec<_> = lines.children().iter().map(place).collect();
        (places, lines.size())
    };
    // All in one: 60, 50, 80 and 300 with three gaps. Each is in the middle of the height.
    let one = [
        (0.0, 5.0, 60.0),
        (70.0, 0.0, 50.0),
        (130.0, 5.0, 80.0),
        (220.0, 6.0, 300.0),
    ];
    let (all, _) = places(400.0);
    // 520 are not there, so the last is below.
    assert_eq!(all[..3], one[..3]);
    assert_eq!(all[3], (0.0, 31.0, 300.0));
    // The third one fits exactly, and one pixel less is not enough.
    assert_eq!(places(210.0).0[2], one[2]);
    let (all, size) = places(209.0);
    let below = [(0.0, 5.0, 60.0), (70.0, 0.0, 50.0), (0.0, 31.0, 80.0)];
    assert_eq!(all[..3], below);
    // What is wider than all there is has a line too, and is cut to it.
    assert_eq!(all[3], (0.0, 51.0, 209.0));
    assert_eq!(size, Size::new(209.0, 59.0));
    // As narrow as it can be, each has its own line.
    let tops: Vec<_> = places(60.0).0.iter().map(|(x, y, _)| (*x, *y)).collect();
    assert_eq!(tops, [(0.0, 0.0), (0.0, 20.0), (0.0, 51.0), (0.0, 71.0)]);
}

#[test]
fn a_line_can_have_everything_at_its_top() {
    let tops = |alignment: Option<Alignment>| {
        let mut ui = ui(alignment, |alignment| {
            let children = [10.0, 30.0].map(|height| Space::new(50.0, height).into());
            let line = wrap(children);
            match *alignment {
                Some(alignment) => line.align_items(alignment),
                None => line,
            }
            .into()
        });
        let root = ui.layout_tree();
        [0, 1].map(|at: usize| root.children()[at].bounds().y)
    };
    assert_eq!(tops(None), [10.0, 0.0]);
    assert_eq!(tops(Some(Alignment::Start)), [0.0, 0.0]);
    assert_eq!(tops(Some(Alignment::End)), [20.0, 0.0]);
}

#[test]
fn lines_are_as_wide_as_the_widest() {
    let mut ui = ui((), |_| {
        let sizes = [60.0, 50.0, 80.0];
        let children = sizes.map(|width| Space::new(width, 10.0).into());
        container(wrap(children).spacing(10.0)).width(130.0).into()
    });
    let root = ui.layout_tree();
    assert_eq!(root.children()[0].size(), Size::new(120.0, 30.0));
}

#[test]
fn lines_of_nothing_and_of_what_fills() {
    let mut nothing = ui((), |_| container(wrap([]).spacing(10.0)).into());
    assert_eq!(nothing.layout_tree().children()[0].size(), Size::ZERO);
    let mut filled = ui((), |_| {
        wrap([
            label("ab"),
            Space::new(Length::Fill, 10.0).into(),
            label("ab"),
        ])
        .into()
    });
    let root = filled.layout_tree();
    let bounds = root.children().iter().map(Node::bounds);
    let bounds: Vec<_> = bounds.map(|b| (b.x, b.y, b.width)).collect();
    assert_eq!(
        bounds,
        [(0.0, 0.0, 16.0), (0.0, 24.0, 400.0), (0.0, 34.0, 16.0)]
    );
}

#[test]
fn a_chosen_button_has_the_accent_around_it_and_in_its_text() {
    let theme = Theme::DARK;
    let colors = |style: ButtonStyle, enabled: bool| {
        let view = |&(style, enabled): &(ButtonStyle, bool)| {
            let press = enabled.then_some(Msg::Add);
            row([button(label("####"))
                .style(style)
                .on_press_maybe(press)
                .into()])
            .into()
        };
        let mut ui = ui((style, enabled), view);
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        let mut canvas = Canvas::new(400, 300, theme.background).expect("canvas");
        Renderer::new().render(&mut scene, &mut canvas, theme.background);
        let size = ui.layout_tree().children()[0].size();
        let (right, middle) = (size.width as u32 - 8, size.height as u32 / 2);
        // The second pixel from the edge, and what there is between the edges.
        let inside = (8..right).filter_map(|x| canvas.pixel(x, middle));
        (canvas.pixel(1, middle), inside.collect::<Vec<_>>())
    };
    let shown = |color: Color| u32::from_be_bytes([0, color.r, color.g, color.b]);
    let (edge, inside) = colors(ButtonStyle::Chosen, true);
    assert_eq!(edge, Some(shown(theme.primary)));
    assert!(inside.contains(&shown(theme.primary)));
    let (edge, inside) = colors(ButtonStyle::Secondary, true);
    assert_eq!(edge, Some(shown(theme.surface)));
    assert!(!inside.contains(&shown(theme.primary)));
    let (edge, inside) = colors(ButtonStyle::Chosen, false);
    assert_ne!(edge, Some(shown(theme.primary)));
    assert_ne!(edge, Some(shown(theme.surface)));
    assert!(!inside.contains(&shown(theme.primary)));
}

/// A row with a button that is seen only while someone turns to the row.
fn quiet_row<'a>(is_nested: bool) -> Element<'a, Msg> {
    let quiet = button(label("####"))
        .style(ButtonStyle::Quiet)
        .in_row(true)
        .on_press(Msg::Add);
    let mut quiet = Element::from(quiet);
    if is_nested {
        quiet = container(quiet).into();
    }
    let style = ContainerStyle {
        attended: Some(Theme::DARK.surface),
        ..ContainerStyle::default()
    };
    let line = row([Space::new(100.0, 20.0).into(), quiet]);
    container(line).style(style).width(Length::Fill).into()
}

/// What is drawn of a [`quiet_row`] whose top is there: its fill, and its button in either color.
#[derive(Debug, PartialEq)]
enum Seen {
    Nothing,
    Row,
    RowAndButton,
    Button,
    /// The pointer is on it, or it has the focus and shows it.
    ButtonInUse,
}

fn seen<S>(ui: &mut UserInterface<Harness<S>>, top: u32) -> Seen {
    let shown = |color: Color| u32::from_be_bytes([0, color.r, color.g, color.b]);
    let theme = Theme::DARK;
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let mut canvas = Canvas::new(400, 300, theme.background).expect("canvas");
    Renderer::new().render(&mut scene, &mut canvas, theme.background);
    let pixels = (top..top + 40).flat_map(|y| (0..400).map(move |x| (x, y)));
    let pixels: Vec<u32> = pixels.filter_map(|(x, y)| canvas.pixel(x, y)).collect();
    let has = |color| pixels.contains(&shown(color));
    match (
        has(theme.surface),
        has(theme.text_muted),
        has(theme.primary),
    ) {
        (_, _, true) => Seen::ButtonInUse,
        (true, true, false) => Seen::RowAndButton,
        (true, false, false) => Seen::Row,
        (false, false, false) => Seen::Nothing,
        (false, true, false) => Seen::Button,
    }
}

#[test]
fn quiet_buttons_are_seen_while_the_pointer_is_in_their_row() {
    for is_nested in [false, true] {
        let mut ui = ui(is_nested, |is_nested| {
            column([quiet_row(*is_nested), quiet_row(*is_nested)]).into()
        });
        assert_eq!(
            (seen(&mut ui, 0), seen(&mut ui, 40)),
            (Seen::Nothing, Seen::Nothing)
        );
        move_to(&mut ui, 50, 10);
        assert_eq!(
            (seen(&mut ui, 0), seen(&mut ui, 40)),
            (Seen::RowAndButton, Seen::Nothing)
        );
        // Over the button too, which cares about the pointer itself.
        move_to(&mut ui, 120, 10);
        assert_eq!(seen(&mut ui, 0), Seen::ButtonInUse);
        move_to(&mut ui, 50, 50);
        assert_eq!(
            (seen(&mut ui, 0), seen(&mut ui, 40)),
            (Seen::Nothing, Seen::RowAndButton)
        );
        move_to(&mut ui, 50, 200);
        assert_eq!(
            (seen(&mut ui, 0), seen(&mut ui, 40)),
            (Seen::Nothing, Seen::Nothing)
        );
        move_to(&mut ui, 50, 10);
        ui.event(window::Event::PointerLeft);
        assert_eq!(seen(&mut ui, 0), Seen::Nothing);
    }
}

/// One that is in no row is always seen, as nothing would show it.
#[test]
fn a_row_hides_no_quiet_buttons_but_its_own() {
    let mut ui = ui((), |_| {
        let quiet = button(label("####"))
            .style(ButtonStyle::Quiet)
            .on_press(Msg::Add);
        let alone = row([Space::new(100.0, 20.0).into(), quiet.into()]);
        column([quiet_row(false), alone.into()]).into()
    });
    assert_eq!(
        (seen(&mut ui, 0), seen(&mut ui, 40)),
        (Seen::Nothing, Seen::Button)
    );
}

/// The system takes the pointer away while a button holds it, after it left the window.
#[test]
fn a_pointer_that_left_during_a_press_is_in_no_row() {
    let mut ui = ui((), |_| quiet_row(false));
    move_to(&mut ui, 120, 10);
    button_event(&mut ui, true, 120, 10);
    ui.event(window::Event::PointerLeft);
    ui.event(window::Event::PointerCaptureLost);
    // It has the focus since the press, and Enter would press it.
    assert_eq!(seen(&mut ui, 0), Seen::Button);

    // What held the pointer goes away first.
    let view = |is_there: &bool| {
        let row = is_there.then(|| quiet_row(false).key("first"));
        column(row.into_iter().chain([quiet_row(false).key("next")])).into()
    };
    let go: fn(&mut bool, &Msg) = |is_there, _| *is_there = false;
    let mut ui = ui_with(true, view, go, (400, 300), 1.0);
    move_to(&mut ui, 120, 10);
    button_event(&mut ui, true, 120, 10);
    ui.event(window::Event::PointerLeft);
    ui.update(Msg::Send);
    assert_eq!(seen(&mut ui, 0), Seen::Nothing);
    ui.event(window::Event::PointerCaptureLost);
    assert_eq!(seen(&mut ui, 0), Seen::Nothing);
}

/// Without one, a field is hardly to be told from what it is on.
#[test]
fn fields_and_lists_have_an_edge() {
    let mut ui = ui(crate::editor::Content::new(), |content| {
        let words: &[&'static str] = &["ab", "cd"];
        let field = crate::widgets::text_input(content).on_action(|a| Msg::Edit(0, a));
        let list = pick_list(words, Some("ab"), Msg::Pick);
        let parts = [field.width(100.0).into(), list.width(100.0).into()];
        column(parts).spacing(10.0).into()
    });
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let theme = Theme::DARK;
    let mut canvas = Canvas::new(400, 300, theme.background).expect("canvas");
    Renderer::new().render(&mut scene, &mut canvas, theme.background);
    let edge = theme.outline;
    let edge = u32::from_be_bytes([0, edge.r, edge.g, edge.b]);
    // One at the top and one at the bottom of each.
    let rows = (0..300).filter(|y| canvas.pixel(50, *y) == Some(edge));
    assert_eq!(rows.count(), 4);
}

/// Two rows to go through with the arrow keys, and a button after them.
fn quiet_list() -> UserInterface<Harness<[u32; 2]>> {
    ui([1, 2], |rows| {
        let list = virtual_list(rows, |row| *row, |_| quiet_row(false));
        let list = list.height(80.0).estimate(40.0).browsable(true);
        let after = button(label("ab")).on_press(Msg::Send);
        column([list.into(), after.into()]).into()
    })
}

#[test]
fn quiet_buttons_are_seen_while_the_keys_are_in_their_row() {
    let mut ui = quiet_list();
    let both = |ui: &mut _| (seen(ui, 0), seen(ui, 40));
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::Nothing));
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Home, false);
    assert_eq!(both(&mut ui), (Seen::RowAndButton, Seen::Nothing));
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::RowAndButton));
    key(&mut ui, Key::Tab, false);
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::ButtonInUse));
    // To what comes after the list, and back.
    key(&mut ui, Key::Tab, false);
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::Nothing));
    key(&mut ui, Key::Tab, true);
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::ButtonInUse));
}

/// The pointer gives the keys to something without saying where they are, until one is pressed.
#[test]
fn keys_after_a_click_into_a_list_show_where_they_are() {
    let mut ui = quiet_list();
    let both = |ui: &mut _| (seen(ui, 0), seen(ui, 40));
    click(&mut ui, 50, 10);
    ui.event(window::Event::PointerLeft);
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::Nothing));
    key(&mut ui, Key::Home, false);
    assert_eq!(both(&mut ui), (Seen::RowAndButton, Seen::Nothing));
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::RowAndButton));
    // Where the pointer clicks into the list again, none of that is left.
    move_to(&mut ui, 50, 10);
    ui.draw(&mut Scene::new());
    ui.take_redraw();
    click(&mut ui, 50, 10);
    assert!(ui.take_redraw());
    ui.event(window::Event::PointerLeft);
    assert_eq!(both(&mut ui), (Seen::Nothing, Seen::Nothing));
    // Enter would press the button that was clicked.
    click(&mut ui, 120, 10);
    ui.event(window::Event::PointerLeft);
    assert_eq!(both(&mut ui), (Seen::RowAndButton, Seen::Nothing));
}

/// The arrow keys scroll in such a row, and show where they are as when they go to another.
#[test]
fn keys_in_a_row_that_is_taller_than_the_view_show_where_they_are() {
    let mut ui = ui([1, 2], |rows| {
        let list = virtual_list(
            rows,
            |row| *row,
            |_| {
                let parts = [Space::new(10.0, 40.0).into(), quiet_row(false)];
                column(parts.into_iter().chain([Space::new(10.0, 300.0).into()])).into()
            },
        );
        list.height(80.0).browsable(true).into()
    });
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Home, false);
    click(&mut ui, 50, 10);
    ui.event(window::Event::PointerLeft);
    assert_eq!(seen(&mut ui, 40), Seen::Nothing);
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(seen(&mut ui, 0), Seen::RowAndButton);
}

/// The row that the keys are on has a list of its own, which they are not in.
#[test]
fn a_list_in_a_row_has_its_own_current_row() {
    let mut ui = ui([1, 2], |rows| {
        let inner = |_: &u32| {
            let list = virtual_list(rows, |row| *row, |_| quiet_row(false));
            list.height(80.0).estimate(40.0).browsable(true).into()
        };
        let list = virtual_list(&rows[..1], |row| *row, inner);
        list.height(200.0).browsable(true).into()
    });
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Home, false);
    assert_eq!(
        (seen(&mut ui, 0), seen(&mut ui, 40)),
        (Seen::Nothing, Seen::Nothing)
    );
}

/// An icon alone names nothing: the button does, and the icon has the button's color.
#[test]
fn an_icon_has_the_color_around_it_and_the_button_its_name() {
    static SQUARE: Drawing = Drawing {
        side: 2.0,
        parts: &[Part::Fill("M0 0H2V2H0Z")],
    };
    let mut ui = ui((), |_| {
        let send = button(icon(&SQUARE, 20.0)).label("Send").padding(4.0);
        send.on_press(Msg::Send).into()
    });
    assert_eq!(ui.layout_tree().size(), Size::new(28.0, 28.0));
    ui.event(window::Event::Access(AccessEvent::Activated));
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let mut canvas = Canvas::new(400, 300, Color::BLACK).expect("a canvas");
    Renderer::new().render(&mut scene, &mut canvas, Color::BLACK);
    let theme = Theme::DARK;
    let at = |x: usize, y: usize| canvas.pixels()[y * 400 + x] & 0xff_ffff;
    let rgb =
        |color: Color| u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b);
    assert_eq!(
        (at(14, 2), at(14, 14)),
        (rgb(theme.primary), rgb(theme.on_primary))
    );
    let tree = ui.take_access_tree().expect("a tree");
    let ids = tree.children(NodeId::WINDOW);
    let button = tree.get(ids[0]).expect("the button");
    assert_eq!((&*button.name, tree.children(ids[0]).len()), ("Send", 0));
}

/// The colors that are in this part of the window, with how many pixels each has.
fn colors_in<A: App>(ui: &mut UserInterface<A>, part: IRect) -> HashMap<u32, usize> {
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let mut canvas = Canvas::new(400, 300, Color::BLACK).expect("a canvas");
    Renderer::new().render(&mut scene, &mut canvas, Color::BLACK);
    let mut colors = HashMap::new();
    for y in part.y0..part.y1 {
        for x in part.x0..part.x1 {
            let at = canvas.pixels()[y as usize * 400 + x as usize];
            *colors.entry(at & 0xff_ffff).or_default() += 1;
        }
    }
    colors
}

fn rgb_of(color: Color) -> u32 {
    u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)
}

#[test]
fn a_tip_is_seen_only_while_someone_is_at_the_button() {
    let mut ui = ui((), |_| {
        let one = |says| button(Space::new(20.0, 20.0)).tip(says).padding(0.0);
        let first = one("Send").on_press(Msg::Send);
        let last = one("Reply").on_press(Msg::Add);
        let parts = [first.into(), Space::new(10.0, 200.0).into(), last.into()];
        column(parts).into()
    });
    let tip = rgb_of(Theme::DARK.text);
    let above_last = IRect::new(0, 170, 100, 220);
    let below_first = IRect::new(0, 20, 100, 60);
    let seen =
        |ui: &mut _| [below_first, above_last].map(|part| colors_in(ui, part).contains_key(&tip));
    assert_eq!(seen(&mut ui), [false, false]);
    // There is no room above the first one.
    ui.event(window::Event::PointerMoved { x: 10, y: 10 });
    assert_eq!(seen(&mut ui), [true, false]);
    ui.event(window::Event::PointerMoved { x: 10, y: 230 });
    assert_eq!(seen(&mut ui), [false, true]);
    ui.event(window::Event::PointerLeft);
    assert_eq!(seen(&mut ui), [false, false]);
    key(&mut ui, Key::Tab, false);
    assert_eq!(seen(&mut ui), [true, false]);
    // Only one at a time, for what was used last. Windows may tell a move that is none.
    ui.event(window::Event::PointerMoved { x: 10, y: 230 });
    assert_eq!(seen(&mut ui), [false, true]);
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Tab, false);
    ui.event(window::Event::PointerMoved { x: 10, y: 230 });
    assert_eq!(seen(&mut ui), [true, false]);
    ui.event(window::Event::PointerMoved { x: 11, y: 230 });
    assert_eq!(seen(&mut ui), [false, true]);
    ui.event(window::Event::Access(AccessEvent::Activated));
    ui.draw(&mut Scene::new());
    let tree = ui.take_access_tree().expect("a tree");
    let names = tree.children(NodeId::WINDOW).iter();
    let names: Vec<_> = names
        .map(|&id| tree.get(id).expect("a button").name.clone())
        .collect();
    assert_eq!(names, ["Send", "Reply"]);
}

/// What a button is about may stand right above it, and is to be read while the tip is there.
#[test]
fn a_tip_is_below_its_button_where_that_is_asked_for() {
    let mut ui = ui((), |_| {
        let send = |space| {
            let send = button(Space::new(20.0, 20.0)).tip("Send").padding(0.0);
            let send = send.tip_below().on_press(Msg::Send);
            [Space::new(20.0, space).into(), send.into()]
        };
        column(send(100.0).into_iter().chain(send(160.0))).into()
    });
    let tip = rgb_of(Theme::DARK.text);
    let mut seen = |y: i32| {
        ui.event(window::Event::PointerMoved { x: 10, y });
        let parts = [(y - 50, y - 10), (y + 10, y + 50)];
        parts.map(|(y0, y1)| {
            colors_in(&mut ui, IRect::new(0, y0, 100, y1.min(300))).contains_key(&tip)
        })
    };
    assert_eq!(seen(110), [false, true]);
    // The window ends there.
    assert_eq!(seen(290), [true, false]);
}

/// Its text is inside it, whichever way that runs.
#[test]
fn a_tip_has_its_text_in_it() {
    for says in ["Send", "\u{5e9}\u{5dc}\u{5d7}"] {
        let mut ui = ui(says, |says| {
            let send = button(Space::new(20.0, 20.0)).tip(*says).padding(0.0);
            send.on_press(Msg::Send).into()
        });
        ui.event(window::Event::PointerMoved { x: 10, y: 10 });
        // Without its edges, which have colors between too.
        let all = colors_in(&mut ui, IRect::new(12, 30, 26, 44));
        assert!(all.len() > 4, "{says}: {all:x?}");
    }
}

#[test]
fn no_tip_is_left_of_a_button_that_was_scrolled_away() {
    let mut ui = ui((), |_| {
        let send = button(Space::new(20.0, 20.0)).tip("Send").padding(0.0);
        let parts = [
            send.on_press(Msg::Send).into(),
            Space::new(20.0, 600.0).into(),
        ];
        let list = scrollable(column(parts)).height(100.0);
        column([Space::new(20.0, 100.0).into(), list.into()]).into()
    });
    let tip = rgb_of(Theme::DARK.text);
    let has = |ui: &mut _| colors_in(ui, IRect::new(0, 0, 100, 200)).contains_key(&tip);
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    assert!(has(&mut ui));
    wheel(&mut ui, 15, 180, -3.0);
    assert!(!has(&mut ui));
}

#[test]
fn the_row_that_is_open_has_a_bar_in_the_accent() {
    let accent = rgb_of(Theme::DARK.primary);
    let bar = |style| {
        let mut ui = ui(style, |style| {
            let row = button(Space::new(80.0, 24.0)).style(*style);
            row.on_press(Msg::Send).into()
        });
        colors_in(&mut ui, IRect::new(0, 0, 3, 40)).contains_key(&accent)
    };
    assert!(bar(ButtonStyle::RowOpen));
    assert!(!bar(ButtonStyle::Row));
}

/// Something comes above a button that has the focus. Enter would press it unseen.
#[test]
fn what_has_the_focus_is_not_pushed_out_of_view() {
    let view = |above: &f32| {
        let parts = [
            Space::new(10.0, *above).into(),
            button(label("ab")).on_press(Msg::Add).into(),
            Space::new(10.0, 400.0).into(),
        ];
        scrollable(column(parts)).height(100.0).into()
    };
    let grow: fn(&mut f32, &Msg) = |above, message| {
        if *message == Msg::Send {
            *above += 200.0;
        }
    };
    let offset = |ui: &mut UserInterface<Harness<f32>>| ui.layout_tree().offset;
    let mut ui = ui_with(20.0, view, grow, (400, 300), 1.0);
    ui.update(Msg::Send);
    assert_eq!(offset(&mut ui), 0.0, "nothing has the focus");
    let mut ui = ui_with(20.0, view, grow, (400, 300), 1.0);
    key(&mut ui, Key::Tab, false);
    ui.draw(&mut Scene::new());
    ui.update(Msg::Send);
    // Its lower edge is at 20 + 200 + 40, and the ring around it takes 4 more.
    assert_eq!(offset(&mut ui), 164.0);
    // Nor if there is less room for it.
    ui.event(window::Event::Resized {
        width: 400,
        height: 60,
    });
    assert_eq!(offset(&mut ui), 204.0);
    // Whoever scrolls away from it wants to see something else, also when more comes before that is
    // drawn.
    wheel(&mut ui, 50, 50, -10.0);
    ui.update(Msg::Send);
    let away = offset(&mut ui);
    assert!(away > 500.0, "{away}");
    ui.update(Msg::Send);
    assert_eq!(offset(&mut ui), away);
}

/// The window is so small for a while that not even the button fits.
#[test]
fn what_has_the_focus_is_in_view_again_when_there_is_room() {
    let view = |above: &f32| {
        let send = button(Space::new(20.0, 40.0))
            .padding(0.0)
            .on_press(Msg::Add);
        let clipped = container(send).clip(true);
        let parts = [
            Space::new(10.0, *above).into(),
            clipped.into(),
            Space::new(10.0, 400.0).into(),
        ];
        scrollable(column(parts)).height(Length::Fill).into()
    };
    let grow: fn(&mut f32, &Msg) = |above, message| {
        if *message == Msg::Send {
            *above += 200.0;
        }
    };
    let mut ui = ui_with(220.0, view, grow, (400, 100), 1.0);
    key(&mut ui, Key::Tab, false);
    let before = ui.layout_tree().offset;
    assert!((160.0..=220.0).contains(&before), "{before}");
    let mut after = 0.0;
    for height in [10, 100] {
        ui.event(window::Event::Resized { width: 400, height });
        after = ui.layout_tree().offset;
        ui.update(Msg::Exit);
        assert_eq!(ui.layout_tree().offset, after);
    }
    assert!((160.0..=220.0).contains(&after), "{after}");
    // What cuts it off does not scroll, and moves with it.
    ui.update(Msg::Send);
    let after = ui.layout_tree().offset;
    assert!((360.0..=420.0).contains(&after), "{after}");
}

/// What the wheel does to a list inside does not move what is around it.
#[test]
fn scrolling_inside_does_not_move_the_outside_back_to_the_focus() {
    let view = |(): &()| {
        let inside = column([
            Space::new(10.0, 120.0).into(),
            button(label("ab")).on_press(Msg::Add).into(),
            Space::new(10.0, 1000.0).into(),
        ]);
        let inside = scrollable(inside).height(160.0);
        scrollable(column([inside.into(), Space::new(10.0, 400.0).into()]))
            .height(100.0)
            .into()
    };
    let mut ui = ui((), view);
    key(&mut ui, Key::Tab, false);
    let before = ui.layout_tree().offset;
    assert_eq!(before, 60.0);
    for _ in 0..4 {
        wheel(&mut ui, 50, 50, -1.0);
        assert_eq!(ui.layout_tree().offset, before);
    }
}

/// There is text above the first button that is longer than the view.
#[test]
fn keys_that_a_button_does_not_use_scroll_what_it_is_in() {
    let view = |(): &()| {
        let parts = [
            Space::new(10.0, 300.0).into(),
            button(label("ab")).on_press(Msg::Add).into(),
        ];
        scrollable(column(parts)).height(100.0).into()
    };
    let mut ui = ui((), view);
    key(&mut ui, Key::Tab, false);
    assert_eq!(ui.layout_tree().offset, 240.0);
    key(&mut ui, Key::Home, false);
    assert_eq!(ui.layout_tree().offset, 0.0);
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(ui.layout_tree().offset, 40.0);
    key(&mut ui, Key::End, false);
    assert_eq!(ui.layout_tree().offset, 240.0);
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui), [Msg::Add]);
}

/// The menu comes to be under a pointer that is held down.
#[test]
fn nothing_is_chosen_from_a_menu_that_moved_under_the_pointer() {
    let view = |above: &f32| {
        let words: &[&'static str] = &["ab", "cd", "ef"];
        let list = pick_list(words, Some("ab"), Msg::Pick).size(16.0);
        let parts = [
            Space::new(10.0, *above).into(),
            list.into(),
            Space::new(10.0, 400.0).into(),
        ];
        scrollable(column(parts)).height(300.0).into()
    };
    // So far that the menu goes above its owner, and so far that both are gone.
    let grow: fn(&mut f32, &Msg) = |above, message| match message {
        Msg::Send => *above += 100.0,
        Msg::Add => *above += 300.0,
        _ => {}
    };
    for message in [Msg::Send, Msg::Add] {
        let mut ui = ui_with(50.0, view, grow, (400, 300), 1.0);
        move_to(&mut ui, 20, 70);
        button_event(&mut ui, true, 20, 70);
        ui.draw(&mut Scene::new());
        ui.update(message.clone());
        ui.draw(&mut Scene::new());
        button_event(&mut ui, false, 20, 70);
        assert_eq!(log(&ui), std::slice::from_ref(&message));
        // Without the menu, what has the keys is in view.
        let is_moved = ui.layout_tree().offset > 50.0;
        assert_eq!(is_moved, message == Msg::Add);
    }
}

#[test]
fn unseen_text_takes_no_room_and_names_what_it_is_in() {
    let view = |_: &()| {
        let name = Element::from(text("Name").unseen());
        button(column([name, label("ab")]))
            .on_press(Msg::Add)
            .padding(0.0)
            .into()
    };
    let mut both = ui((), view);
    let mut one = ui((), |_| button(label("ab")).padding(0.0).into());
    assert_eq!(both.layout_tree().size(), one.layout_tree().size());
    both.event(window::Event::Access(AccessEvent::Activated));
    both.draw(&mut Scene::new());
    let tree = both.take_access_tree().expect("a tree");
    let ids = tree.children(NodeId::WINDOW);
    assert_eq!(tree.get(ids[0]).expect("the button").name, "Name ab");
}

#[test]
fn untold_text_has_its_room_and_names_nothing() {
    let view = |_: &()| {
        let mark = Element::from(text("N").untold());
        let press = button(row([mark, label("ab")])).on_press(Msg::Add);
        column([press.into(), text("c").untold().into()]).into()
    };
    let mut ui = ui((), view);
    let root = ui.layout_tree();
    assert!(root.children()[1].size().width > 0.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    ui.draw(&mut Scene::new());
    let tree = ui.take_access_tree().expect("a tree");
    let ids = tree.children(NodeId::WINDOW);
    assert_eq!(ids.len(), 1);
    assert_eq!(tree.get(ids[0]).expect("the button").name, "ab");
}

#[test]
fn text_beside_a_button_wraps_at_the_width_it_really_gets() {
    // 30 narrow characters (240 px) beside a button: the text must not be measured against the
    // whole row and then squeezed.
    let mut ui = ui((), |_| {
        row([
            text("aaaa aaaa aaaa aaaa aaaa aaaa")
                .size(16.0)
                .width(Length::Fill)
                .into(),
            button(label("Send")).on_press(Msg::Add).into(),
        ])
        .spacing(8.0)
        .width(220.0)
        .into()
    });
    let root = ui.layout_tree();
    let (paragraph, button) = (&root.children()[0], &root.children()[1]);
    // The button: "Send" (32 px) plus 16 px padding each side.
    assert_eq!(button.size(), Size::new(64.0, 40.0));
    assert_eq!(button.bounds().x, 220.0 - 64.0);
    let width = 220.0 - 64.0 - 8.0;
    assert_eq!(paragraph.size().width, width);
    let laid = paragraph.text().expect("a paragraph");
    assert_eq!(laid.width(), Some(width));
    // 148 px holds three words (36 + 4 + 36 + 4 + 36 = 116) a line: two lines.
    assert_eq!(laid.layout().lines().len(), 2);
    assert_eq!(paragraph.size().height, 48.0);
    assert!(laid.layout().lines().iter().all(|l| l.width <= width));
}

#[test]
fn filling_under_an_unbounded_limit_shrinks_and_filling_across_stretches() {
    let mut ui = ui((), |_| {
        scrollable(
            column([
                Space::new(Length::Fill, Length::Fill).into(),
                row([label("ab"), vertical_rule().into()]).into(),
            ])
            .width(Length::Fill),
        )
        .into()
    });
    let root = ui.layout_tree();
    let content = &root.children()[0];
    let filler = &content.children()[0];
    // Fill height inside a scrollable has nothing to fill: it shrinks to nothing.
    assert_eq!(filler.size(), Size::new(400.0, 0.0));
    let rule = &content.children()[1].children()[1];
    assert_eq!(
        rule.size(),
        Size::new(1.0, 24.0),
        "the rule stretches to the row"
    );
}

#[test]
fn aligned_text_lands_inside_its_shrunk_box() {
    let mut ui = ui((), |_| {
        container(text("ab").size(16.0).align(Align::Right))
            .width(Length::Fill)
            .into()
    });
    let root = ui.layout_tree();
    let paragraph = &root.children()[0];
    assert_eq!(paragraph.size().width, 16.0);
    let laid = paragraph.text().expect("a paragraph");
    // Laid out again at its own width: right alignment puts the glyphs at its left edge, not
    // 384 px away at the edge of the room it was offered.
    assert_eq!(laid.layout().glyphs()[0].x, 0.0);
}

#[test]
fn containers_pad_align_and_cap_their_width() {
    let mut ui = ui((), |_| {
        container(label("ab"))
            .padding(10.0)
            .width(Length::Fill)
            .max_width(200.0)
            .align_x(Alignment::Center)
            .into()
    });
    let root = ui.layout_tree();
    assert_eq!(root.size(), Size::new(200.0, 44.0));
    assert_eq!(
        root.children()[0].bounds(),
        Rect::new(10.0 + 82.0, 10.0, 16.0, 24.0)
    );
}

// Identity and state.

#[derive(Default)]
struct Rows {
    banner: bool,
    keyed: bool,
}

fn rows_view(state: &Rows) -> Element<'_, Msg> {
    let mut children: Vec<Element<'_, Msg>> = Vec::new();
    if state.banner {
        children.push(label("banner"));
    }
    let list = scrollable(column(
        (0..40).map(|i| label(if i % 2 == 0 { "even" } else { "odd" })),
    ))
    .height(100.0);
    let list: Element<'_, Msg> = list.into();
    children.push(if state.keyed {
        list.key("history")
    } else {
        list
    });
    column(children).width(Length::Fill).into()
}

fn scroll_offset<S>(ui: &mut UserInterface<Harness<S>>) -> i32 {
    let root = ui.layout_tree();
    let list = root.children().last().expect("the list");
    list.scroll
}

#[test]
fn keyed_widgets_keep_their_state_when_siblings_arrive() {
    for keyed in [true, false] {
        let mut ui = ui_with(
            Rows {
                banner: false,
                keyed,
            },
            rows_view,
            |state, _| state.banner = true,
            (400, 300),
            1.0,
        );
        ui.layout_tree();
        wheel(&mut ui, 50, 50, -2.0);
        assert_eq!(scroll_offset(&mut ui), 96);
        ui.update(Msg::Add);
        let offset = scroll_offset(&mut ui);
        if keyed {
            assert_eq!(offset, 96, "a keyed list keeps its offset");
        } else {
            assert_eq!(offset, 0, "an unkeyed list's id moved with its index");
        }
    }
}

// Buttons, capture and messages.

fn two_buttons(_: &()) -> Element<'_, Msg> {
    row([
        button(label("one")).on_press(Msg::Press(1)).into(),
        button(label("two")).on_press(Msg::Press(2)).into(),
        button(label("off")).into(),
    ])
    .spacing(10.0)
    .into()
}

#[test]
fn the_app_puts_text_on_the_clipboard() {
    let mut ui = ui((), two_buttons);
    let written = |ui: &mut UserInterface<Harness<()>>, ok| {
        let mut written = None;
        ui.write_clipboard_with(|text| {
            written = Some(text.to_owned());
            ok
        });
        written
    };
    ui.update(Msg::Press(1));
    assert_eq!(written(&mut ui, true), None);
    ui.update(Msg::Toggle("copy"));
    ui.update(Msg::Press(1));
    assert_eq!(written(&mut ui, true).as_deref(), Some("last"));
    assert_eq!(log(&ui).last(), Some(&Msg::Press(10)));
    assert_eq!(written(&mut ui, true), None, "once");
    // Another program may keep the clipboard, and then the app is told.
    ui.update(Msg::Toggle("copy"));
    assert_eq!(written(&mut ui, false).as_deref(), Some("last"));
    assert_eq!(log(&ui).last(), Some(&Msg::Press(11)));
}

#[test]
fn a_button_takes_the_keys_once_for_each_time_it_is_asked_to() {
    // The revision for the second button, and whether it can be pressed.
    let mut ui = ui_with(
        (None, true),
        |&(revision, is_enabled)| {
            let mut second =
                button(label("two")).on_press_maybe(is_enabled.then_some(Msg::Press(2)));
            if let Some(revision) = revision {
                second = second.focus(revision);
            }
            let first = button(label("one")).on_press(Msg::Press(1));
            row([first.into(), second.into()]).into()
        },
        |state, message| match message {
            Msg::Toggle("on") => state.1 = !state.1,
            Msg::Add => state.0 = Some(state.0.map_or(0, |revision| revision + 1)),
            _ => {}
        },
        (400, 300),
        1.0,
    );
    let pressed = |ui: &mut UserInterface<Harness<(Option<u64>, bool)>>| {
        ui.layout_tree();
        let before = log(ui).len();
        key(ui, Key::Enter, false);
        log(ui)[before..].to_vec()
    };
    assert_eq!(pressed(&mut ui), []);
    ui.update(Msg::Add);
    assert_eq!(pressed(&mut ui), [Msg::Press(2)]);
    // It does not hold on to them.
    key(&mut ui, Key::Tab, true);
    assert_eq!(pressed(&mut ui), [Msg::Press(1)]);
    ui.update(Msg::Add);
    assert_eq!(pressed(&mut ui), [Msg::Press(2)]);
    // One that cannot be pressed leaves them alone, and takes them as soon as it can.
    ui.update(Msg::Toggle("on"));
    ui.update(Msg::Add);
    assert_eq!(pressed(&mut ui), []);
    ui.update(Msg::Toggle("on"));
    assert_eq!(pressed(&mut ui), [Msg::Press(2)]);
}

#[test]
fn a_click_is_a_press_and_a_release_on_the_button() {
    let mut ui = ui((), two_buttons);
    ui.layout_tree();
    // Buttons are 56 x 40 ("one" is 24 px plus 32 of padding), 10 apart.
    click(&mut ui, 20, 20);
    assert_eq!(log(&ui), [Msg::Press(1)]);
    // While pressed, the button remembers the pointer is over it across passes: moving
    // within it changes nothing.
    move_to(&mut ui, 20, 20);
    button_event(&mut ui, true, 20, 20);
    ui.take_redraw();
    move_to(&mut ui, 22, 21);
    assert!(!ui.take_redraw());
    button_event(&mut ui, false, 22, 21);
    assert_eq!(log(&ui), [Msg::Press(1), Msg::Press(1)]);
    let log_len = 2;
    // Pressed on one, released on two: nothing, and two never saw a press.
    move_to(&mut ui, 20, 20);
    button_event(&mut ui, true, 20, 20);
    move_to(&mut ui, 80, 20);
    button_event(&mut ui, false, 80, 20);
    assert_eq!(log(&ui).len(), log_len);
    // Pressed, then the system took the pointer: no click, and nothing stays captured.
    button_event(&mut ui, true, 20, 20);
    ui.event(window::Event::PointerCaptureLost);
    button_event(&mut ui, false, 20, 20);
    assert_eq!(log(&ui).len(), log_len);
    // A disabled button does nothing.
    click(&mut ui, 150, 20);
    assert_eq!(log(&ui).len(), log_len);
}

#[test]
fn losing_window_focus_cancels_a_press() {
    let mut ui = ui((), two_buttons);
    ui.layout_tree();
    move_to(&mut ui, 20, 20);
    button_event(&mut ui, true, 20, 20);
    ui.event(window::Event::Focused(false));
    button_event(&mut ui, false, 20, 20);
    assert_eq!(log(&ui), []);
}

#[test]
fn tab_moves_focus_in_order_and_keys_activate() {
    let mut ui = ui((), two_buttons);
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    let first = ui.focused();
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui), [Msg::Press(1)]);
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Space, false);
    assert_eq!(log(&ui), [Msg::Press(1), Msg::Press(2)]);
    // The disabled button is skipped: Tab wraps to the first.
    key(&mut ui, Key::Tab, false);
    assert_eq!(ui.focused(), first);
    key(&mut ui, Key::Tab, true);
    assert_ne!(ui.focused(), first);
    // A key the input method consumed is not Tab.
    let focused = ui.focused();
    key(&mut ui, Key::ImeProcess, false);
    assert_eq!(ui.focused(), focused);
}

#[test]
fn clicks_focus_without_a_ring_and_tab_focus_shows_one() {
    let mut ui = ui((), two_buttons);
    ui.layout_tree();
    click(&mut ui, 20, 20);
    assert!(ui.focused().is_some());
    assert!(!ui.core_focus_visible());
    key(&mut ui, Key::Tab, false);
    assert!(ui.core_focus_visible());
    // A click on nothing focusable clears focus.
    click(&mut ui, 300, 200);
    assert_eq!(ui.focused(), None);
}

/// The app may have put another button in its place, which nobody has read yet.
#[test]
fn a_double_click_presses_only_the_button_it_began_on() {
    let view = |pressed: &u32| {
        // The fourth one stays.
        let at = (*pressed).min(3);
        column([Element::from(button(label("Next")).on_press(Msg::Press(at))).key(at)]).into()
    };
    let mut ui = ui_with(0, view, |pressed, _| *pressed += 1, (400, 300), 1.0);
    let start = Instant::now();
    let mut click_at = |ms: u64, x: i32, y: i32| {
        ui.set_clock(start + Duration::from_millis(ms));
        click(&mut ui, x, y);
        ui.app().state
    };
    assert_eq!(click_at(0, 12, 12), 1);
    assert_eq!(click_at(200, 13, 12), 1, "the second one of a double click");
    assert_eq!(click_at(650, 12, 12), 1, "the third one");
    assert_eq!(click_at(700, 25, 12), 2, "somewhere else on it");
    assert_eq!(
        click_at(1201, 25, 12),
        3,
        "after the time of a double click"
    );
    assert_eq!(click_at(1202, 25, 20), 4, "further down on it");
    // The same button may be clicked as fast as one likes.
    assert_eq!(click_at(1203, 25, 20), 5);
    assert_eq!(click_at(1204, 25, 20), 6);

    // Whoever scrolls in between sees what comes.
    let mut ui = ui_with(0, view, |pressed, _| *pressed += 1, (400, 300), 1.0);
    ui.set_clock(start);
    click(&mut ui, 12, 12);
    // It does not look pressed either, and does not get the keys.
    button_event(&mut ui, true, 12, 12);
    assert_eq!(ui.focused(), None, "the one that had them is gone");
    ui.take_redraw();
    move_to(&mut ui, 13, 12);
    assert!(!ui.take_redraw());
    button_event(&mut ui, false, 13, 12);
    assert_eq!(ui.app().state, 1);
    wheel(&mut ui, 12, 12, 1.0);
    click(&mut ui, 12, 12);
    assert_eq!(ui.app().state, 2);
}

/// Nothing reads a code whose squares differ in size, or that is light on dark.
#[test]
fn squares_are_whole_pixels_and_the_same_in_every_theme() {
    let view = |(): &()| {
        let picture = squares(3, 11.0, |x, y| x == y || y == 2).label("picture");
        row([picture.into(), label("beside")]).into()
    };
    let mut ui = ui_with((), view, |(), _| {}, (400, 300), 1.5);
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let background = Theme::DARK.background;
    let mut canvas = Canvas::new(400, 300, background).expect("canvas");
    Renderer::new().render(&mut scene, &mut canvas, background);
    let outside = canvas.pixel(300, 200);
    for y in 0..16 {
        for x in 0..15 {
            let expected = match (x / 5, y / 5) {
                (_, 3) => outside,
                (x, y) if x == y || y == 2 => Some(0),
                _ => Some(0x00ff_ffff),
            };
            assert_eq!(canvas.pixel(x, y), expected, "{x} {y}");
        }
    }
    ui.event(window::Event::Access(AccessEvent::Activated));
    let tree = ui.take_access_tree().expect("a tree");
    let picture = tree.get(tree.hit(7, 7)).expect("a node");
    assert_eq!((picture.role, &*picture.name), (Role::Image, "picture"));
    assert_eq!((picture.bounds.width, picture.bounds.height), (15, 15));
}

#[test]
fn a_picture_keeps_its_proportions_in_the_room_there_is() {
    let red = Image::from_rgba8(4, 2, &[255, 0, 0, 255].repeat(8)).expect("an image");
    let red = Arc::new(red);
    // The size that is wanted, the room, and what comes of it.
    for (size, room, expected) in [
        ((40.0, 20.0), (100.0, 100.0), (40, 20)),
        ((40.0, 20.0), (20.0, 100.0), (20, 10)),
        ((40.0, 20.0), (100.0, 5.0), (10, 5)),
        ((0.0, 20.0), (100.0, 100.0), (0, 0)),
        ((f32::NAN, 20.0), (100.0, 100.0), (0, 0)),
        ((20.0, f32::INFINITY), (100.0, 100.0), (0, 0)),
    ] {
        for scale in [1.0, 2.0] {
            let view = |(image, size, room): &(Arc<Image>, (f32, f32), (f32, f32))| {
                let shown = picture(image, Size::new(size.0, size.1)).label("picture");
                let shown = container(shown).max_width(room.0).max_height(room.1);
                row([shown.into(), label("beside")]).into()
            };
            let mut ui = ui_with(
                (Arc::clone(&red), size, room),
                view,
                |_, _| {},
                (400, 300),
                scale,
            );
            let mut scene = Scene::new();
            ui.draw(&mut scene);
            let background = Theme::DARK.background;
            let mut canvas = Canvas::new(400, 300, background).expect("canvas");
            Renderer::new().render(&mut scene, &mut canvas, background);
            let is_red = |x: u32, y: u32| canvas.pixel(x, y) == Some(0x00ff_0000);
            let wide = (0..400).filter(|x| is_red(*x, 0)).count();
            let high = (0..300).filter(|y| is_red(0, *y)).count();
            let expected = (expected.0 * scale as usize, expected.1 * scale as usize);
            assert_eq!((wide, high), expected, "{size:?} {room:?} {scale}");
            if wide > 0 {
                ui.event(window::Event::Access(AccessEvent::Activated));
                let tree = ui.take_access_tree().expect("a tree");
                let node = tree.get(tree.hit(1, 1)).expect("a node");
                assert_eq!((node.role, &*node.name), (Role::Image, "picture"));
            }
        }
    }
}

#[test]
fn a_thin_picture_can_be_seen_wherever_it_is() {
    let red = Image::from_rgba8(1, 1, &[255, 0, 0, 255]).expect("an image");
    let red = Arc::new(red);
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for above in [0.0, 0.3, 0.5, 0.7] {
            let view = |(image, above): &(Arc<Image>, f32)| {
                let gap = Space::new(1.0, *above);
                column([gap.into(), picture(image, Size::new(80.0, 0.1)).into()]).into()
            };
            let state = (Arc::clone(&red), above);
            let mut ui = ui_with(state, view, |_, _| {}, (400, 300), scale);
            let mut scene = Scene::new();
            ui.draw(&mut scene);
            let background = Theme::DARK.background;
            let mut canvas = Canvas::new(400, 300, background).expect("canvas");
            Renderer::new().render(&mut scene, &mut canvas, background);
            let is_red = |y: &u32| canvas.pixel(9, *y) == Some(0x00ff_0000);
            assert_eq!((0..300).filter(is_red).count(), 1, "{scale} {above}");
        }
    }
}

#[test]
fn squares_take_no_more_room_than_there_is() {
    let background = Theme::DARK.background;
    // Too little room for all of them: one pixel each, and only those that fit.
    for (count, room, wide) in [(3, 7.0, 6), (3, 2.0, 2), (0, 9.0, 0)] {
        let view = |&(count, room): &(usize, f32)| {
            let picture = squares(count, 90.0, |_, _| true).label("picture");
            let picture = container(picture).max_width(room).max_height(room);
            row([picture.into(), label("beside")]).into()
        };
        let mut ui = ui_with((count, room), view, |_, _| {}, (400, 300), 1.0);
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        let mut canvas = Canvas::new(400, 300, background).expect("canvas");
        Renderer::new().render(&mut scene, &mut canvas, background);
        let is_dark = |x: &u32| canvas.pixel(*x, 0) == Some(0);
        let dark: Vec<u32> = (0..100).filter(is_dark).collect();
        assert_eq!(dark, (0..wide).collect::<Vec<u32>>(), "{count} {room}");
        // What stands beside it starts where it ends.
        let beside = ui.layout_tree().children()[1].bounds().x;
        assert_eq!(beside, wide as f32, "{count} {room}");
    }
}

// Hover and idling.

#[test]
fn pointer_moves_update_hover_without_building_the_view() {
    let mut ui = ui((), two_buttons);
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    assert!(!ui.take_redraw(), "nothing changed since the frame");
    let views = ui.stats().views;
    move_to(&mut ui, 20, 20);
    assert!(ui.hovered().is_some());
    assert!(ui.take_redraw(), "hovering a button changes its look");
    assert_eq!(ui.cursor(), window::Cursor::Pointer);
    move_to(&mut ui, 25, 22);
    assert!(
        !ui.take_redraw(),
        "moving within the button changes nothing"
    );
    move_to(&mut ui, 300, 200);
    assert!(ui.take_redraw());
    assert_eq!(ui.cursor(), window::Cursor::Default);
    move_to(&mut ui, 310, 210);
    assert!(
        !ui.take_redraw(),
        "an idle pointer over nothing costs no frame"
    );
    assert_eq!(ui.stats().views, views);
}

#[test]
fn widgets_that_leave_the_view_lose_focus_and_capture() {
    let mut ui = ui_with(
        true,
        |shown| {
            if *shown {
                two_buttons(&())
            } else {
                label("gone")
            }
        },
        |shown, _| *shown = false,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    move_to(&mut ui, 20, 20);
    button_event(&mut ui, true, 20, 20);
    ui.update(Msg::Add);
    ui.layout_tree();
    assert_eq!(ui.focused(), None);
    button_event(&mut ui, false, 20, 20);
    assert_eq!(log(&ui), [Msg::Add], "no click from a button that left");
}

// Scrolling.

fn nested(_: &()) -> Element<'_, Msg> {
    let inner = scrollable(column((0..10).map(|_| label("inner")))).height(48.0);
    let outer = column([inner.into()])
        .push(column((0..20).map(|_| label("outer"))))
        .width(Length::Fill);
    scrollable(outer).height(200.0).into()
}

#[test]
fn the_wheel_scrolls_the_innermost_scrollable_then_passes_the_rest_on() {
    let mut ui = ui((), nested);
    ui.layout_tree();
    let offsets = |ui: &mut UserInterface<Harness<()>>| {
        let root = ui.layout_tree();
        let inner = &root.children()[0].children()[0];
        (inner.scroll, root.scroll)
    };
    // Over the inner list (10 lines, 240 px, in 48 px): one notch scrolls it 48 px.
    wheel(&mut ui, 50, 10, -1.0);
    assert_eq!(offsets(&mut ui), (48, 0));
    // It can scroll 192 px in all; the rest of 5 notches (240 px) goes to the outer list.
    wheel(&mut ui, 50, 10, -5.0);
    assert_eq!(offsets(&mut ui), (192, 96));
    // Scrolling back toward the start goes to the inner list first again.
    wheel(&mut ui, 50, 10, 1.0);
    // The inner list moved up with the outer one: the pointer is now over the outer content.
    let (inner, outer) = offsets(&mut ui);
    assert_eq!(inner + outer, 192 + 96 - 48);
}

#[test]
fn scroll_offsets_are_whole_physical_pixels_and_scrolling_moves_pixels() {
    let mut ui = ui_with(
        (),
        |_| {
            scrollable(column(
                (0..200).map(|i| label(if i % 3 == 0 { "line ab" } else { "line" })),
            ))
            .into()
        },
        |_, _| {},
        (300, 200),
        1.25,
    );
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(300, 200, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    let mut frame = |ui: &mut UserInterface<Harness<()>>| {
        ui.draw(&mut scene);
        renderer.render(&mut scene, &mut canvas, Theme::DARK.background)
    };
    let first = frame(&mut ui);
    assert!(first.full);
    let same = frame(&mut ui);
    assert_eq!(
        (same.repainted, same.scrolled),
        (0, 0),
        "an unchanged frame costs nothing"
    );
    // A touchpad's fraction of a notch: 0.3 x 48 = 14.4 logical = 18 physical pixels.
    wheel(&mut ui, 100, 100, -0.3);
    let root = ui.layout_tree();
    assert_eq!(root.scroll, 18);
    let scrolled = frame(&mut ui);
    assert!(scrolled.scrolled > 0, "{scrolled:?}");
    assert!(
        scrolled.repainted < u64::from(300_u32 * 200) / 2,
        "{scrolled:?}"
    );
}

#[test]
fn tab_brings_a_focused_widget_into_view() {
    let mut ui = ui((), |_| {
        scrollable(
            column((0..20).map(|i| button(label("go")).on_press(Msg::Press(i)).into()))
                .spacing(10.0),
        )
        .height(100.0)
        .into()
    });
    ui.layout_tree();
    for _ in 0..5 {
        key(&mut ui, Key::Tab, false);
    }
    let root = ui.layout_tree();
    // The fifth button spans 200..240 in the content; the 100 px viewport must show it, and
    // the ring around it.
    assert_eq!(root.scroll, 144);
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui), [Msg::Press(4)]);
}

// Input methods.

struct ImeProbe(u32);

impl Widget<Msg> for ImeProbe {
    fn layout(&self, _cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        Node::new(Size::new(50.0, 20.0)).interest(Interest {
            focusable: true,
            ime: true,
            ..Interest::default()
        })
    }

    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}

    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        match event {
            Event::Ime(ime) if cx.is_target(node) => {
                cx.publish(Msg::Ime(self.0, format!("{ime:?}")));
                Status::Captured
            }
            Event::Key(key) if cx.is_target(node) => {
                cx.publish(Msg::Ime(self.0, format!("{:?}", key.key)));
                Status::Captured
            }
            _ => Status::Ignored,
        }
    }
}

/// Takes focus and keys like `ImeProbe`, but no text from the input method.
struct KeyProbe(u32);

impl Widget<Msg> for KeyProbe {
    fn layout(&self, _cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        Node::new(Size::new(50.0, 20.0)).interest(Interest {
            focusable: true,
            ..Interest::default()
        })
    }

    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}

    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        ImeProbe(self.0).event(cx, node, event)
    }
}

#[test]
fn text_from_the_input_method_skips_a_focused_widget_that_takes_none() {
    let mut ui = ui_with(
        false,
        |plain| {
            if *plain {
                Element::new(KeyProbe(1))
            } else {
                Element::new(ImeProbe(0))
            }
        },
        |plain, _| *plain = true,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    ui.update(Msg::Add);
    // Still focused, as it is still focusable, but it no longer takes text.
    ui.event(window::Event::Ime(window::ImeEvent::Commit("x".into())));
    assert!(ui.focused().is_some());
    assert!(!ui.ime_allowed());
    // Only Tab's release reached it, as a key.
    assert_eq!(log(&ui), [Msg::Ime(0, "Tab".into()), Msg::Add]);
}

#[test]
fn a_composition_stays_with_its_owner_when_focus_moves() {
    let mut ui = ui((), |_| {
        row([Element::new(ImeProbe(0)), Element::new(ImeProbe(1))]).into()
    });
    ui.layout_tree();
    click(&mut ui, 25, 10);
    assert!(ui.ime_allowed());
    // Keys the input method consumed never reach the widget: no shortcut, no Enter.
    key(&mut ui, Key::ImeProcess, false);
    assert_eq!(log(&ui), []);
    ui.event(window::Event::Ime(window::ImeEvent::Start));
    // The probe takes every key, so Tab moves focus only when the probe passes it on: move it
    // the way a click would.
    click(&mut ui, 75, 10);
    // Disabling the IME on the focus change confirms the composition afterwards.
    ui.event(window::Event::Ime(window::ImeEvent::Commit("日本".into())));
    ui.event(window::Event::Ime(window::ImeEvent::End));
    ui.event(window::Event::Ime(window::ImeEvent::Commit("x".into())));
    let owners: Vec<u32> = log(&ui)
        .iter()
        .map(|m| match m {
            Msg::Ime(owner, _) => *owner,
            _ => 99,
        })
        .collect();
    assert_eq!(owners, [0, 0, 0, 1]);
}

// Messages from other threads, and caches.

#[test]
fn sent_messages_run_in_order_in_bounded_batches() {
    let mut ui = ui((), two_buttons);
    let sender = ui.sender();
    let thread = std::thread::spawn(move || {
        for i in 0..5 {
            assert!(sender.send(Msg::Press(i)));
        }
    });
    thread.join().expect("sending thread");
    assert!(ui.process_messages(3), "two more wait");
    assert!(!ui.process_messages(3));
    let expected: Vec<Msg> = (0..5).map(Msg::Press).collect();
    assert_eq!(log(&ui), expected);
    assert!(ui.take_redraw());
}

#[test]
fn text_is_shaped_once_while_it_stays_in_view() {
    let mut ui = ui((), two_buttons);
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let first = ui.stats().text;
    ui.draw(&mut scene);
    ui.event(window::Event::Resized {
        width: 500,
        height: 300,
    });
    ui.draw(&mut scene);
    let after = ui.stats().text;
    assert_eq!(
        after.shaped, first.shaped,
        "neither a frame nor a resize reshapes"
    );
    assert!(after.hits > first.hits);
}

// Review regressions.

#[derive(Default)]
struct Slot {
    stage: u8,
}

fn slot_view(slot: &Slot) -> Element<'_, Msg> {
    let child: Element<'_, Msg> = match slot.stage {
        0 => button(label("one")).on_press(Msg::Press(1)).into(),
        1 => Space::new(56.0, 40.0).into(),
        2 => button(label("two")).on_press(Msg::Press(2)).into(),
        _ => button(label("off")).into(),
    };
    row([child]).into()
}

#[test]
fn a_widget_that_takes_a_pressed_buttons_slot_inherits_no_press() {
    let mut ui = ui_with(
        Slot::default(),
        slot_view,
        |slot, m| {
            if *m == Msg::Add {
                slot.stage += 1;
            }
        },
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    move_to(&mut ui, 20, 20);
    button_event(&mut ui, true, 20, 20);
    ui.update(Msg::Add);
    ui.layout_tree();
    ui.update(Msg::Add);
    ui.layout_tree();
    button_event(&mut ui, false, 20, 20);
    assert_eq!(log(&ui), [Msg::Add, Msg::Add]);
}

#[test]
fn a_button_that_becomes_disabled_loses_focus() {
    let mut ui = ui_with(
        Slot { stage: 2 },
        slot_view,
        |slot, _| slot.stage = 3,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    assert!(ui.focused().is_some());
    ui.update(Msg::Add);
    ui.layout_tree();
    assert_eq!(ui.focused(), None);
}

#[test]
fn only_the_button_that_pressed_ends_a_capture() {
    let mut ui = ui((), two_buttons);
    ui.layout_tree();
    move_to(&mut ui, 20, 20);
    button_event(&mut ui, true, 20, 20);
    for pressed in [true, false] {
        ui.event(window::Event::PointerButton {
            button: PointerButton::Right,
            pressed,
            x: 20,
            y: 20,
        });
    }
    assert_eq!(
        log(&ui),
        [],
        "the right button neither clicks nor ends the press"
    );
    button_event(&mut ui, false, 20, 20);
    assert_eq!(log(&ui), [Msg::Press(1)]);
}

#[test]
fn a_composition_whose_owner_left_goes_nowhere() {
    let mut ui = ui_with(
        true,
        |both| {
            let mut children = Vec::new();
            if *both {
                children.push(Element::new(ImeProbe(0)).key(0));
            }
            children.push(Element::new(ImeProbe(1)).key(1));
            row(children).into()
        },
        |both, _| *both = false,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    click(&mut ui, 25, 10);
    ui.event(window::Event::Ime(window::ImeEvent::Start));
    ui.update(Msg::Add);
    // The owner is gone; the other probe now sits under the pointer and takes focus.
    click(&mut ui, 25, 10);
    ui.event(window::Event::Ime(window::ImeEvent::Commit("日本".into())));
    ui.event(window::Event::Ime(window::ImeEvent::End));
    let to_second = log(&ui)
        .iter()
        .filter(|m| matches!(m, Msg::Ime(1, _)))
        .count();
    assert_eq!(to_second, 0, "{:?}", log(&ui));
    // The next composition goes to the focused probe.
    ui.event(window::Event::Ime(window::ImeEvent::Start));
    assert!(matches!(log(&ui).last(), Some(Msg::Ime(1, _))));
}

#[test]
fn tab_sees_widgets_added_since_the_last_frame() {
    let mut ui = ui_with(
        false,
        |shown| {
            if *shown {
                two_buttons(&())
            } else {
                label("nothing")
            }
        },
        |shown, _| *shown = true,
        (400, 300),
        1.0,
    );
    ui.draw(&mut Scene::new());
    ui.update(Msg::Add);
    key(&mut ui, Key::Tab, false);
    assert!(ui.focused().is_some());
}

#[test]
fn keys_reach_a_focused_widget_inside_a_button() {
    let mut ui = ui((), |_| {
        button(Element::new(ImeProbe(7))).on_press(Msg::Add).into()
    });
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Enter, false);
    // The probe takes every key it gets (the second Tab's release included); the button gets
    // none of them.
    assert!(
        log(&ui).contains(&Msg::Ime(7, "Enter".into())),
        "{:?}",
        log(&ui)
    );
    assert!(!log(&ui).contains(&Msg::Add));
}

#[test]
fn alt_space_does_not_press_a_button() {
    let mut ui = ui((), two_buttons);
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    ui.event(window::Event::Key(KeyEvent {
        key: Key::Space,
        scancode: 0,
        pressed: true,
        repeat: false,
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    }));
    assert_eq!(log(&ui), []);
}

#[test]
fn hover_and_clicks_agree_on_what_sticks_out_of_its_parent() {
    let mut ui = ui((), |_| {
        row([
            Space::new(50.0, 10.0).into(),
            container(button(label("x")).on_press(Msg::Add))
                .padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: -20.0,
                })
                .into(),
        ])
        .into()
    });
    ui.layout_tree();
    // The button starts at x 30, its container at x 50.
    move_to(&mut ui, 40, 10);
    let hovered = ui.hovered().is_some();
    click(&mut ui, 40, 10);
    assert_eq!(hovered, !log(&ui).is_empty(), "hover and click disagree");
}

/// A press gives the focus to a button at the lower edge. A key would bring its ring into view too.
#[test]
fn what_a_press_leads_to_moves_as_little_as_it_can() {
    for (by_key, scroll) in [(false, 0), (true, 4)] {
        let mut ui = ui_with(
            0,
            |revision| {
                let first = button(Space::new(20.0, 16.0)).padding(0.0);
                // It ends where the view does.
                let last = button(Space::new(20.0, 16.0)).padding(0.0);
                let last = last.on_press(Msg::Add).focus(*revision);
                let parts = [
                    first.on_press(Msg::Send).into(),
                    Space::new(20.0, 68.0).into(),
                    last.into(),
                    Space::new(20.0, 200.0).into(),
                ];
                scrollable(column(parts)).height(100.0).into()
            },
            |revision, _| *revision += 1,
            (200, 200),
            1.0,
        );
        ui.layout_tree();
        click(&mut ui, 10, 8);
        // Another key right after it changes nothing.
        key(&mut ui, Key::Shift, true);
        ui.layout_tree();
        assert_eq!(ui.layout_tree().scroll, 0);
        if by_key {
            key(&mut ui, Key::Enter, false);
        } else {
            // Once more at the same place, where the focus has moved away meanwhile.
            click(&mut ui, 10, 8);
        }
        ui.layout_tree();
        assert_eq!(ui.layout_tree().scroll, scroll, "{by_key}");
    }
}

#[test]
fn revealing_through_nested_scrollables_shows_the_target() {
    let mut ui = ui((), |_| {
        let inner = scrollable(
            column((0..10).map(|i| button(label("go")).on_press(Msg::Press(i)).into()))
                .spacing(0.0),
        )
        .height(60.0);
        scrollable(column([inner.into(), Space::new(10.0, 200.0).into()]))
            .height(100.0)
            .into()
    });
    ui.layout_tree();
    for _ in 0..5 {
        key(&mut ui, Key::Tab, false);
    }
    // The fifth button spans 160..200 in the inner content: the inner list scrolls by 140, and
    // by 4 for the ring. The outer one need not move, since the inner viewport is in view.
    let root = ui.layout_tree();
    let inner = &root.children()[0].children()[0];
    assert_eq!((inner.scroll, root.scroll), (144, 0));
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui), [Msg::Press(4)]);
}

#[test]
fn a_scrollbar_does_not_keep_itself_after_a_widening() {
    let mut first = ui((), |_| scrollable(label("aa aa")).height(30.0).into());
    let mut bars = Vec::new();
    for width in [30, 40] {
        first.event(window::Event::Resized { width, height: 300 });
        let root = first.layout_tree();
        bars.push(root.clip.map(|c| c.width) != Some(root.size().width));
    }
    // 36 px of text: at 30 px it wraps to two 24 px lines and overflows, so it takes the bar;
    // at 40 px it would still wrap beside the bar, but fits on one line without it.
    assert_eq!(bars, [true, false]);
    let mut second = ui((), |_| scrollable(label("aa aa aa")).height(30.0).into());
    let mut bars = Vec::new();
    for width in [40, 70] {
        second.event(window::Event::Resized { width, height: 300 });
        let root = second.layout_tree();
        bars.push(root.clip.map(|c| c.width) != Some(root.size().width));
    }
    // "aa aa aa" is 56 px: at 40 px it overflows and takes the bar; at 70 px it fits without.
    assert_eq!(bars, [true, false]);
}

#[test]
fn filling_across_takes_the_room_offered() {
    // A rule fills the row's height, so the row takes the window's.
    let mut ruled = ui((), |_| row([label("ab"), vertical_rule().into()]).into());
    let root = ruled.layout_tree();
    assert_eq!(root.size().height, 300.0);
    assert_eq!(root.children()[1].size(), Size::new(1.0, 300.0));
    // A filling child keeps its width beside a narrow sibling in a shrinking column.
    let mut ui = ui((), |_| {
        column([
            scrollable(label("ab")).height(30.0).into(),
            Space::new(10.0, 10.0).into(),
        ])
        .into()
    });
    let root = ui.layout_tree();
    assert_eq!(root.children()[0].size().width, 400.0);
}

#[test]
fn zero_portions_count_as_one() {
    let mut ui = ui((), |_| {
        row([
            Space::new(Length::FillPortion(0), 10.0).into(),
            Space::new(Length::Fill, 10.0).into(),
        ])
        .width(Length::Fill)
        .into()
    });
    let root = ui.layout_tree();
    let widths: Vec<f32> = root.children().iter().map(|n| n.size().width).collect();
    assert_eq!(widths, [200.0, 200.0]);
}

#[test]
fn text_metrics_follow_the_scale_even_at_the_same_physical_size() {
    let mut ui = ui_with(
        16.0_f32,
        |size| text("ab").size(*size).into(),
        |size, _| *size = 8.0,
        (400, 300),
        1.0,
    );
    assert_eq!(ui.layout_tree().size().width, 16.0);
    ui.update(Msg::Add);
    ui.event(window::Event::ScaleFactorChanged { scale: 2.0 });
    // 8 logical px at 2x is the same 16 physical px, so the shaping is shared, but in logical
    // pixels the text is half as wide.
    assert_eq!(ui.layout_tree().size().width, 8.0);
}

#[test]
fn bad_wheel_deltas_and_deep_offsets_are_harmless() {
    let mut ui = ui((), |_| {
        let deep = |inner: Element<'static, Msg>| -> Element<'static, Msg> {
            scrollable(column([inner, Space::new(10.0, 3.0e9).into()]))
                .height(100.0)
                .into()
        };
        deep(deep(deep(Space::new(10.0, 3.0e9).into())))
    });
    ui.layout_tree();
    wheel(&mut ui, 5, 5, -1.0e12);
    wheel(&mut ui, 5, 5, f32::NAN);
    wheel(&mut ui, 5, 5, f32::INFINITY);
    let root = ui.layout_tree();
    assert!(root.scroll > 0);
    wheel(&mut ui, 5, 5, 1.0e12);
    assert_eq!(ui.layout_tree().scroll, 0, "the offset stayed a number");
}

#[test]
fn the_end_of_a_scroll_reaches_the_last_physical_row() {
    // Bottom edges at 100.6 and 100.4 snap to 101 and 100: one row to scroll.
    let mut past = ui((), |_| {
        scrollable(Space::new(10.0, 100.6)).height(100.4).into()
    });
    past.layout_tree();
    wheel(&mut past, 5, 5, -1.0);
    assert_eq!(past.layout_tree().scroll, 1);
    // At 100.4 and 100.2 both snap to 100: scrolling would only show a blank row.
    let mut flush = ui((), |_| {
        scrollable(Space::new(10.0, 100.4)).height(100.2).into()
    });
    flush.layout_tree();
    wheel(&mut flush, 5, 5, -1.0);
    assert_eq!(flush.layout_tree().scroll, 0);
}

#[test]
fn a_press_just_below_the_drawn_thumb_pages() {
    let mut ui = ui((), |_| {
        scrollable(Space::new(10.0, 410.0)).height(100.0).into()
    });
    ui.layout_tree();
    // The thumb is 100 * 100 / 410 = 24.39 px tall, drawn over rows 0 to 23.
    click(&mut ui, 395, 24);
    // A page is 90% of the viewport.
    assert_eq!(ui.layout_tree().scroll, 90);
}

#[test]
fn a_translucent_box_shows_through_a_scrollable_inside_it() {
    let mut ui = ui((), |_| {
        container(scrollable(Space::new(10.0, 1000.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .background(Color::rgba(255, 0, 0, 128))
            .into()
    });
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    let pixel = canvas.pixels()[150 * 400 + 200];
    let background = canvas.pixels()[0];
    assert_eq!(pixel, background, "same tint everywhere inside the box");
    let red_channel = (pixel >> 16) & 0xff;
    assert!(
        red_channel > 100,
        "the tint survived the scroll layer: {pixel:#x}"
    );
}

#[test]
fn text_that_does_not_fit_is_cut_to_its_box() {
    let mut ui = ui((), |_| row([text("a").size(16.0).width(4.0).into()]).into());
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    let background = canvas.pixels()[399];
    // The box glyph covers x 0.8 to 7.2 and its row 10 is inked; the box ends at x 4.
    assert_ne!(
        canvas.pixels()[10 * 400 + 2],
        background,
        "the glyph is drawn"
    );
    assert_eq!(
        canvas.pixels()[10 * 400 + 6],
        background,
        "but not past the box"
    );
}

#[test]
fn senders_wake_the_loop_once_per_batch() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut ui = ui((), two_buttons);
    let sender = ui.sender();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    assert!(!sender.set_waker(Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
        true
    })));
    let count = || wakes.load(Ordering::Relaxed);
    for _ in 0..5 {
        assert!(sender.send(Msg::Add));
    }
    // One wake covers the backlog: while it is unhandled, sends post nothing.
    assert_eq!(count(), 1);
    assert!(ui.process_messages(3));
    assert!(!ui.process_messages(3));
    // An update that sends again does not wake the loop either: its frame comes first, and
    // only settling after it decides whether to go on.
    assert!(sender.send(Msg::Add));
    assert_eq!(count(), 1);
    assert!(
        ui.settle_messages(),
        "a message waits: the loop wakes itself"
    );
    assert!(!ui.process_messages(3));
    assert!(!ui.settle_messages());
    assert!(sender.send(Msg::Add));
    assert_eq!(count(), 2, "a settled queue is woken again");
    sender.close();
    assert!(!sender.send(Msg::Add));
}

#[test]
fn a_sender_waits_for_room_until_the_loop_took_some_or_has_ended() {
    let mut ui = ui((), two_buttons);
    let sender = ui.sender();
    let waiting = |count: usize| {
        let start = std::time::Instant::now();
        while !format!("{sender:?}").contains(&format!("queued: {count} ")) {
            assert!(start.elapsed().as_secs() < 30, "{sender:?}");
            std::thread::yield_now();
        }
    };
    std::thread::scope(|scope| {
        let many = scope.spawn(|| (0..5).all(|_| sender.send_with_room(Msg::Add, 2)));
        waiting(2);
        std::thread::sleep(std::time::Duration::from_millis(50));
        waiting(2);
        assert!(!ui.process_messages(10));
        waiting(2);
        assert!(!ui.process_messages(10));
        assert!(many.join().expect("no panic"));
        // The fifth one, and one that finds room only once the loop has ended.
        assert!(sender.send(Msg::Add));
        let last = scope.spawn(|| sender.send_with_room(Msg::Add, 2));
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!last.is_finished());
        sender.close();
        assert!(!last.join().expect("no panic"));
    });
}

#[test]
fn a_wake_that_fails_lets_the_next_send_try_again() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let ui = ui((), two_buttons);
    let sender = ui.sender();
    let tries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&tries);
    sender.set_waker(Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed) > 0
    }));
    assert!(sender.send(Msg::Add));
    assert!(sender.send(Msg::Add));
    assert_eq!(tries.load(Ordering::Relaxed), 2);
    assert!(sender.send(Msg::Add));
    assert_eq!(
        tries.load(Ordering::Relaxed),
        2,
        "the second wake got through"
    );
}

#[test]
fn a_key_never_reaches_a_widget_its_own_layout_retires() {
    let mut ui = ui_with(
        Morph::default(),
        morph_view,
        |morph, _| morph.stage = 1,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    ui.update(Msg::Add);
    // No frame between: the End key's own layout finds the scrollable no longer focusable.
    key(&mut ui, Key::End, false);
    assert_eq!(ui.layout_tree().children()[0].scroll, 0);
}

#[test]
fn a_captured_button_does_not_click_outside_its_parent() {
    let mut ui = ui((), |_| {
        row([
            Space::new(50.0, 10.0).into(),
            container(button(label("x")).on_press(Msg::Add))
                .padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: -20.0,
                })
                .into(),
        ])
        .into()
    });
    ui.layout_tree();
    move_to(&mut ui, 55, 10);
    button_event(&mut ui, true, 55, 10);
    // x 40 is on the button but outside its container: as unclickable as it is unhoverable.
    move_to(&mut ui, 40, 10);
    button_event(&mut ui, false, 40, 10);
    assert_eq!(log(&ui), []);
}

#[test]
fn far_pointer_positions_during_a_drag_are_harmless() {
    let mut ui = ui((), |_| {
        let inner = scrollable(Space::new(10.0, 1000.0)).height(100.0);
        scrollable(
            column([Space::new(10.0, 48.0).into(), inner.into()]).push(Space::new(10.0, 1000.0)),
        )
        .into()
    });
    ui.layout_tree();
    wheel(&mut ui, 5, 5, -1.0);
    // The inner list's thumb (x 380 to 390, beside the outer bar), 48 px down the content, is
    // now at the top of the window: drag it with the outer offset in play.
    move_to(&mut ui, 385, 2);
    button_event(&mut ui, true, 385, 2);
    move_to(&mut ui, 385, i32::MAX);
    move_to(&mut ui, 385, i32::MIN);
    button_event(&mut ui, false, 385, i32::MIN);
}

#[test]
fn a_shrinking_scrollable_too_narrow_for_a_bar_keeps_none() {
    let mut ui = ui((), |_| {
        scrollable(Space::new(5.0, 1000.0))
            .width(Length::Shrink)
            .height(100.0)
            .into()
    });
    assert_eq!(ui.layout_tree().size(), Size::new(5.0, 100.0));
}

#[test]
fn a_thin_border_survives_a_scrollable_inside_its_box() {
    let mut ui = ui((), |_| {
        container(scrollable(Space::new(10.0, 1000.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(0.25)
            .style(ContainerStyle {
                background: Some(Color::rgba(200, 0, 0, 255)),
                border: Some((Color::rgba(255, 255, 255, 255), 0.25)),
                ..ContainerStyle::default()
            })
            .into()
    });
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    let edge = canvas.pixels()[150 * 400];
    let inside = canvas.pixels()[150 * 400 + 200];
    assert_ne!(edge, inside, "the border at x 0 was cleared: {edge:#x}");
}

#[test]
fn a_zero_width_border_still_survives_a_scrollable_inside_its_box() {
    let mut ui = ui((), |_| {
        container(scrollable(Space::new(10.0, 1000.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(ContainerStyle {
                background: Some(Color::rgba(200, 0, 0, 255)),
                border: Some((Color::rgba(255, 255, 255, 255), 0.0)),
                ..ContainerStyle::default()
            })
            .into()
    });
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    let edge = canvas.pixels()[150 * 400];
    let inside = canvas.pixels()[150 * 400 + 200];
    assert_ne!(edge, inside, "the border at x 0 was cleared: {edge:#x}");
}

#[test]
fn what_sticks_out_of_the_root_is_not_clicked() {
    let mut ui = ui((), |_| {
        container(button(label("x")).width(70.0).on_press(Msg::Add))
            .width(50.0)
            .padding(Padding {
                top: 0.0,
                right: -20.0,
                bottom: 0.0,
                left: 0.0,
            })
            .into()
    });
    assert_eq!(ui.layout_tree().children()[0].bounds().width, 70.0);
    move_to(&mut ui, 40, 10);
    button_event(&mut ui, true, 40, 10);
    move_to(&mut ui, 60, 10);
    button_event(&mut ui, false, 60, 10);
    assert_eq!(log(&ui), []);
    click(&mut ui, 40, 10);
    assert_eq!(log(&ui), [Msg::Add]);
}

#[test]
fn the_end_of_a_scroll_lands_on_the_last_row_wherever_the_viewport_sits() {
    // At y 0.4, the viewport's bottom edge (100.4) snaps to 100 and the content's (100.6) to
    // 101: one row to scroll, though the heights alone snap alike.
    let mut ui = ui((), |_| {
        column([
            Space::new(10.0, 0.4).into(),
            scrollable(Space::new(10.0, 100.2)).height(100.0).into(),
        ])
        .into()
    });
    ui.layout_tree();
    wheel(&mut ui, 5, 50, -1.0);
    assert_eq!(ui.layout_tree().children()[1].scroll, 1);
}

#[test]
fn a_bar_kept_through_a_resize_goes_once_the_width_settles() {
    // 21 words of 16 px and 20 spaces: 416 px.
    let mut ui = ui((), |_| {
        scrollable(text("aa ".repeat(21).trim_end().to_owned()).size(16.0))
            .height(25.0)
            .into()
    });
    // At 200 px (210 less the bar) it wraps to three lines, 72 px: over twice the viewport.
    ui.event(window::Event::Resized {
        width: 210,
        height: 300,
    });
    ui.layout_tree();
    let _ = ui.take_redraw();
    // At 420 it is one line, 24 px, and fits; with the bar kept, as a resize does without
    // asking, it is two lines at 410 and still overflows.
    ui.event(window::Event::Resized {
        width: 420,
        height: 300,
    });
    let _ = ui.take_redraw();
    let kept = ui.layout_tree();
    assert_eq!(kept.clip.map(|c| c.width), Some(410.0));
    assert!(
        ui.take_redraw(),
        "a kept bar asks for a pass that checks it"
    );
    let checked = ui.layout_tree();
    assert_eq!(checked.clip.map(|c| c.width), Some(420.0));
    assert!(!ui.take_redraw());
    // The same through frames: the frame that keeps the bar asks for the one that checks it.
    let mut scene = Scene::new();
    ui.event(window::Event::Resized {
        width: 210,
        height: 300,
    });
    ui.draw(&mut scene);
    ui.event(window::Event::Resized {
        width: 420,
        height: 300,
    });
    ui.draw(&mut scene);
    assert!(ui.take_redraw());
    ui.draw(&mut scene);
    assert!(!ui.take_redraw());
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(420.0));
}

/// Measures its child at one width, then lays it out at another, as some containers do.
struct Twice<'a>(Element<'a, Msg>);

impl Widget<Msg> for Twice<'_> {
    fn layout(&self, cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        let id = cx.child_id(&self.0);
        for width in [300.0, 310.0] {
            let limits = Limits::new(Size::ZERO, Size::new(width, 100.0));
            let child = cx.layout_child(id, &self.0, &limits);
            if width == 310.0 {
                return Node::with_children(child.size(), vec![child]);
            }
        }
        unreachable!()
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        cx.draw_child(&self.0, &node.children()[0]);
    }

    fn event(&self, _cx: &mut EventCx<'_, Msg>, _node: &Node, _event: &Event) -> Status {
        Status::Ignored
    }
}

#[test]
fn a_scrollable_laid_out_at_two_widths_settles_in_a_still_window() {
    let mut ui = ui((), |_| {
        let list = scrollable(text("aa ".repeat(60).trim_end().to_owned()).size(16.0)).height(25.0);
        Element::new(Twice(list.into()))
    });
    let mut scene = Scene::new();
    for _ in 0..3 {
        ui.draw(&mut scene);
    }
    assert!(!ui.take_redraw(), "frames keep coming in a still window");
    // The same while the window is resized: one more frame once it ends, then none.
    ui.event(window::Event::Resized {
        width: 500,
        height: 300,
    });
    ui.draw(&mut scene);
    ui.draw(&mut scene);
    ui.draw(&mut scene);
    assert!(!ui.take_redraw());
}

#[test]
fn reveal_spares_no_pixels_it_has_no_room_for() {
    let mut ui = ui((), |_| {
        // A one-pixel target in a one-pixel viewport, under an inner list scrolled by a
        // fraction: sparing a pixel around it would leave no room for the target itself.
        let target = scrollable(Space::new(10.0, 1.0))
            .height(1.0)
            .focusable(true);
        let inner = scrollable(column([
            Space::new(10.0, 5.25).into(),
            target.into(),
            Space::new(10.0, 100.0).into(),
        ]))
        .height(20.0);
        scrollable(column([
            Space::new(10.0, 5.0).into(),
            inner.into(),
            Space::new(10.0, 100.0).into(),
        ]))
        .height(1.0)
        .into()
    });
    ui.layout_tree();
    wheel(&mut ui, 5, 0, -10.0 / 48.0);
    // The inner list is under the pointer now, 5 px up: scroll it by a quarter pixel.
    wheel(&mut ui, 5, 0, -0.25 / 48.0);
    key(&mut ui, Key::Tab, false);
    ui.layout_tree();
    let visible = ui.focused_visible().expect("a target");
    assert!(
        !visible.is_empty(),
        "the target is clipped away: {visible:?}"
    );
}

#[test]
fn no_update_runs_after_one_asks_to_exit() {
    let mut ui = ui((), two_buttons);
    let sender = ui.sender();
    for message in [Msg::Add, Msg::Exit, Msg::Add, Msg::Add] {
        sender.send(message);
    }
    assert!(!ui.process_messages(10));
    assert_eq!(log(&ui), [Msg::Add, Msg::Exit]);
    assert!(ui.take_exit());
}

#[test]
fn a_bar_goes_when_the_viewport_grows_taller_at_the_same_width() {
    let mut ui = ui_with(
        20.0_f32,
        |height| {
            scrollable(text("aa ".repeat(21).trim_end().to_owned()).size(16.0))
                .height(*height)
                .into()
        },
        |height, _| *height = 25.0,
        (420, 300),
        1.0,
    );
    // 416 px of text: one 24 px line at 420, two at 410 beside the bar. Too tall for 20.
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(410.0));
    ui.update(Msg::Add);
    // At 25 the one line fits once the bar's column is back.
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(420.0));
}

#[test]
fn a_widget_back_in_its_slot_does_not_find_the_state_it_left() {
    let mut ui = ui_with(
        false,
        |away| {
            if *away {
                Space::new(10.0, 10.0).into()
            } else {
                scrollable(Space::new(10.0, 1000.0)).height(100.0).into()
            }
        },
        |away, _| *away = !*away,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    wheel(&mut ui, 5, 5, -1.0);
    assert_eq!(ui.layout_tree().scroll, 48);
    ui.update(Msg::Add);
    ui.layout_tree();
    ui.update(Msg::Add);
    assert_eq!(ui.layout_tree().scroll, 0);
}

#[test]
fn a_wake_that_fails_leaves_the_messages_to_the_loop() {
    use std::sync::Arc;

    let mut ui = ui((), two_buttons);
    let sender = ui.sender();
    let tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&tries);
    sender.set_waker(Arc::new(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        false
    }));
    let tries = || tries.load(std::sync::atomic::Ordering::Relaxed);
    assert!(!ui.claim_stranded_messages());
    assert!(sender.send(Msg::Add));
    assert_eq!(tries(), 1);
    assert!(ui.claim_stranded_messages());
    // Claimed: the loop has them, and senders stay quiet as after a wake.
    assert!(!ui.claim_stranded_messages());
    assert!(sender.send(Msg::Add));
    assert_eq!(tries(), 1);
    assert!(!ui.process_messages(10));
    assert!(!ui.settle_messages());
    assert!(!ui.claim_stranded_messages());
}

#[derive(Default)]
struct Morph {
    stage: u8,
}

/// A slot that holds a focusable, overflowing scrollable, then the same scrollable not
/// focusable, then a button.
fn morph_view(morph: &Morph) -> Element<'_, Msg> {
    let child: Element<'_, Msg> = match morph.stage {
        0 | 1 => scrollable(Space::new(10.0, 1000.0))
            .height(100.0)
            .focusable(morph.stage == 0)
            .into(),
        _ => button(label("one")).on_press(Msg::Press(1)).into(),
    };
    column([child]).width(Length::Fill).into()
}

#[test]
fn focus_leaves_a_widget_that_stops_being_focusable() {
    let mut ui = ui_with(
        Morph::default(),
        morph_view,
        |morph, _| morph.stage = 1,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    key(&mut ui, Key::Tab, false);
    assert!(ui.focused().is_some());
    ui.update(Msg::Add);
    ui.layout_tree();
    // Still there and still hoverable, but no longer focusable.
    assert_eq!(ui.focused(), None);
}

#[test]
fn the_bar_of_a_scrollable_with_little_height_still_drags() {
    fn view((): &()) -> Element<'_, Msg> {
        let rows = (0..10).map(|_| label("row"));
        scrollable(column(rows).width(Length::Fill))
            .height(20.0)
            .into()
    }
    let mut ui = ui((), view);
    let scroll = |ui: &mut UserInterface<Harness<()>>| ui.layout_tree().scroll;
    assert_eq!(scroll(&mut ui), 0);
    move_to(&mut ui, 395, 5);
    button_event(&mut ui, true, 395, 5);
    move_to(&mut ui, 395, 200);
    assert_eq!(scroll(&mut ui), 220, "ten rows of 24 px in 20 px");
}

#[test]
fn a_drag_survives_its_scrollable_changing_how_it_takes_focus() {
    let mut ui = ui_with(
        Morph::default(),
        morph_view,
        |morph, _| morph.stage = 1,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    move_to(&mut ui, 395, 5);
    button_event(&mut ui, true, 395, 5);
    ui.update(Msg::Add);
    move_to(&mut ui, 395, 50);
    assert!(ui.captured());
    assert!(
        ui.layout_tree().children()[0].scroll > 0,
        "the drag scrolled"
    );
}

#[test]
fn a_button_that_replaces_a_dragged_scrollbar_is_not_clicked() {
    let mut ui = ui_with(
        Morph { stage: 1 },
        morph_view,
        |morph, _| morph.stage = 2,
        (400, 300),
        1.0,
    );
    ui.layout_tree();
    // Grab the thumb at the top of the bar.
    move_to(&mut ui, 395, 5);
    button_event(&mut ui, true, 395, 5);
    assert!(ui.captured());
    ui.update(Msg::Add);
    ui.layout_tree();
    assert!(
        !ui.captured(),
        "the button inherited the scrollbar's capture"
    );
    // The slot is a button now, under the pointer; the drag's release is not its click.
    move_to(&mut ui, 20, 20);
    button_event(&mut ui, false, 20, 20);
    assert_eq!(log(&ui), [Msg::Add]);
}

#[test]
fn a_revealed_target_is_in_view_as_drawn_through_fractional_scrollables() {
    let mut ui = ui((), |_| {
        // A one-pixel focus target 14 px into an inner list that sits at 60.5 in the outer.
        let target = scrollable(Space::new(10.0, 1.0))
            .height(1.0)
            .focusable(true);
        let inner = scrollable(column([
            Space::new(10.0, 14.0).into(),
            target.into(),
            Space::new(10.0, 100.0).into(),
        ]))
        .height(10.0);
        scrollable(column([
            Space::new(10.0, 60.5).into(),
            inner.into(),
            Space::new(10.0, 200.0).into(),
        ]))
        .height(50.0)
        .into()
    });
    ui.layout_tree();
    // The outer by 15 px, then the inner, now at 45.5, by 5.25.
    wheel(&mut ui, 5, 5, -15.0 / 48.0);
    wheel(&mut ui, 5, 47, -5.25 / 48.0);
    key(&mut ui, Key::Tab, false);
    ui.layout_tree();
    let visible = ui.focused_visible().expect("a target");
    assert!(
        !visible.is_empty(),
        "the target is clipped away: {visible:?}"
    );
}

#[test]
fn revealing_upward_through_nested_scrollables_moves_the_outer_one_too() {
    let mut ui = ui((), |_| {
        let inner = scrollable(column(
            (0..10).map(|i| button(label("go")).on_press(Msg::Press(i)).into()),
        ))
        .height(60.0);
        scrollable(column([inner.into(), Space::new(10.0, 200.0).into()]))
            .height(50.0)
            .into()
    });
    ui.layout_tree();
    for _ in 0..10 {
        key(&mut ui, Key::Tab, false);
    }
    let offsets = |ui: &mut UserInterface<Harness<()>>| {
        let root = ui.layout_tree();
        (root.children()[0].children()[0].scroll, root.scroll)
    };
    // The last button (360..400) at the inner list's bottom: its 20..60 shows through an
    // outer list scrolled by 10, and by 4 for the ring.
    assert_eq!(offsets(&mut ui), (340, 14));
    key(&mut ui, Key::Tab, true);
    // The one before it (320..360) moves to the inner list's top, 0..40: the outer list must
    // scroll back to show it, with 4 above it for the ring.
    assert_eq!(offsets(&mut ui), (316, 0));
}

/// Looks like the system asks.
struct Follower {
    dark: bool,
}

impl App for Follower {
    type Message = bool;

    fn update(&mut self, dark: bool, _: &mut AppCx<'_, bool>) {
        self.dark = dark;
    }

    fn view(&self) -> Element<'_, bool> {
        text("theme").into()
    }

    fn theme(&self) -> Theme {
        if self.dark { Theme::DARK } else { Theme::LIGHT }
    }

    fn color_scheme_changed(&self, scheme: Option<ColorScheme>) -> Option<bool> {
        Some(scheme != Some(ColorScheme::Light))
    }
}

#[test]
fn the_system_s_color_scheme_reaches_the_app_and_every_pixel() {
    let mut ui = UserInterface::new(Follower { dark: true }, fonts(), (200, 100), 1.0);
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(200, 100, ui.background()).expect("canvas");
    let mut scene = Scene::new();
    let mut frame = |ui: &mut UserInterface<Follower>| {
        ui.draw(&mut scene);
        renderer.render(&mut scene, &mut canvas, ui.background());
        canvas.pixels().to_vec()
    };
    let dark = frame(&mut ui);
    ui.take_redraw();
    for (scheme, is_dark) in [
        (Some(ColorScheme::Light), false),
        (None, true),
        (Some(ColorScheme::Light), false),
        (Some(ColorScheme::Dark), true),
    ] {
        ui.event(window::Event::ColorSchemeChanged(scheme));
        assert!(ui.take_redraw(), "{scheme:?}");
        assert_eq!(ui.app().dark, is_dark);
        let pixels = frame(&mut ui);
        let same = pixels.iter().zip(&dark).filter(|(a, b)| a == b).count();
        assert_eq!(same, if is_dark { dark.len() } else { 0 }, "{scheme:?}");
    }
}

#[test]
fn apps_that_do_not_ask_keep_their_colors() {
    let mut ui = ui((), |()| label("theme"));
    ui.draw(&mut Scene::new());
    ui.take_redraw();
    ui.event(window::Event::ColorSchemeChanged(Some(ColorScheme::Light)));
    assert!(!ui.take_redraw());
}

#[test]
fn an_app_is_told_once_that_it_starts_before_anything_else() {
    struct Starting(Vec<&'static str>);
    impl App for Starting {
        type Message = ();

        fn started(&mut self, cx: &mut AppCx<'_, ()>) {
            self.0.push("started");
            cx.sender().send(());
            cx.announce("here");
        }

        fn update(&mut self, (): (), _: &mut AppCx<'_, ()>) {
            self.0.push("message");
        }

        fn view(&self) -> Element<'_, ()> {
            assert_eq!(self.0.first(), Some(&"started"));
            crate::widgets::text("x").into()
        }
    }
    let mut ui = UserInterface::new(Starting(Vec::new()), fonts(), (400, 300), 1.0);
    ui.layout_tree();
    ui.process_messages(10);
    ui.layout_tree();
    assert_eq!(ui.app().0, ["started", "message"]);
    assert_eq!(ui.take_announcements(), ["here"]);
}

/// An app that tells of what comes while nobody looks.
#[derive(Default)]
struct Teller {
    heard: Vec<Option<bool>>,
}

impl App for Teller {
    type Message = Option<bool>;

    fn update(&mut self, message: Option<bool>, cx: &mut AppCx<'_, Option<bool>>) {
        self.heard.push(message);
        let notice = |title: &str| Notice {
            title: title.to_owned(),
            text: String::new(),
            count: 1,
            is_quiet: false,
            is_only_count: false,
        };
        if message == Some(false) {
            cx.notify(Some(notice("first")));
            cx.notify(Some(notice("last")));
        } else {
            cx.notify(None);
        }
    }

    fn view(&self) -> Element<'_, Option<bool>> {
        text("x").into()
    }

    fn focus_changed(&self, is_focused: bool) -> Option<Option<bool>> {
        Some(Some(is_focused))
    }

    fn notice_chosen(&self) -> Option<Option<bool>> {
        Some(None)
    }
}

#[test]
fn an_app_tells_the_user_while_they_are_away() {
    let mut ui = UserInterface::new(Teller::default(), fonts(), (100, 100), 1.0);
    assert_eq!(ui.take_notice(), None);
    ui.event(window::Event::Focused(false));
    let notice = ui.take_notice().flatten().expect("a notice");
    assert_eq!(notice.title, "last");
    assert_eq!(ui.take_notice(), None);
    ui.event(window::Event::NoticeChosen);
    assert_eq!(ui.take_notice(), Some(None));
    ui.event(window::Event::Focused(true));
    assert_eq!(ui.app().heard, [Some(false), None, Some(true)]);
}

/// Asks for frames while it may move.
struct Moving;

impl Widget<Msg> for Moving {
    fn layout(&self, _cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        Node::new(Size::new(10.0, 10.0))
    }

    fn draw(&self, cx: &mut DrawCx<'_>, _node: &Node) {
        if cx.may_move() {
            cx.draw_again_in(Duration::from_millis(16));
            cx.draw_again_in(Duration::from_millis(40));
        }
    }
}

#[test]
fn what_moves_gets_frames_only_while_the_user_is_at_the_window() {
    let mut ui = ui((), |_| Element::new(Moving));
    let start = Instant::now();
    ui.set_clock(start);
    let mut next = |event: Option<window::Event>| {
        event.into_iter().for_each(|it| ui.event(it));
        let is_wanted = ui.take_redraw();
        ui.draw(&mut Scene::new());
        (is_wanted, ui.next_frame())
    };
    let soon = Some(start + Duration::from_millis(16));
    assert_eq!(next(None), (true, soon));
    assert_eq!(next(None), (false, soon));
    assert_eq!(next(Some(window::Event::Focused(false))), (true, None));
    assert_eq!(next(Some(window::Event::Focused(true))), (true, soon));
    ui.set_motion_welcome(false);
    ui.draw(&mut Scene::new());
    assert_eq!(ui.next_frame(), None);
}

/// What a [`Knowing`] was told when it was last drawn: its own place, the pointer, what has the focus in
/// it, and what is in view.
type Told = Option<(Rect, Option<Point>, Option<Rect>, Rect)>;

/// As high as it may be at least, around a button that is 40 from its top.
struct Knowing<'a> {
    button: Element<'a, Msg>,
    told: &'a std::cell::Cell<Told>,
    height: f32,
}

impl Widget<Msg> for Knowing<'_> {
    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let id = cx.child_id(&self.button);
        let mut button = cx.layout_child(id, &self.button, &limits.loose());
        button.move_to(0.0, 40.0);
        Node::with_children(limits.clamp(Size::new(100.0, self.height)), vec![button])
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let told = (node.bounds(), cx.pointer(), cx.focused_in(node), cx.view());
        self.told.set(Some(told));
        cx.draw_child(&self.button, &node.children()[0]);
    }

    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        cx.forward(std::slice::from_ref(&self.button), node.children(), event)
    }
}

#[test]
fn what_is_drawn_knows_the_pointer_and_the_focus_where_it_is_scrolled_to() {
    type State = (std::cell::Cell<Told>, f32);
    fn view((told, height): &State) -> Element<'_, Msg> {
        let knowing = Knowing {
            button: container(button(text("a")).on_press(Msg::Press(1)))
                .padding(8.0)
                .into(),
            told,
            height: *height,
        };
        scrollable(Element::new(knowing)).fills(true).into()
    }
    for (height, scrolled) in [(20.0, 0.0), (900.0, 48.0)] {
        let state = (std::cell::Cell::new(None), height);
        let mut ui = ui_with(state, view, |_, _| {}, (800, 600), 2.0);
        let mut told = |event| {
            ui.event(event);
            ui.draw(&mut Scene::new());
            ui.app().state.0.get().expect("it was drawn")
        };
        let at = |x, y| window::Event::PointerMoved { x, y };
        let (bounds, pointer, focus, view) = told(at(20, 100));
        assert_eq!((view.y, view.height), (0.0, 300.0));
        // The window is 300 high in its units.
        assert_eq!(bounds.height, height.max(300.0));
        assert_eq!((pointer, focus), (Some(Point::new(10.0, 50.0)), None));
        let tab = window::Event::Key(KeyEvent {
            key: Key::Tab,
            scancode: 0,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        });
        assert_eq!(told(tab).2.expect("the button").y, 48.0);
        let wheel = window::Event::Wheel {
            dx: 0.0,
            dy: -1.0,
            x: 20,
            y: 100,
        };
        let (_, pointer, focus, view) = told(wheel);
        let pointer = pointer.expect("it is in the window");
        assert_eq!(pointer.y, 50.0 + scrolled);
        assert_eq!(view.y, scrolled);
        assert_eq!(focus.expect("the button").y, 48.0);
        assert_eq!(told(at(20, 700)).1, None, "below the window");
    }
}

/// Something that scrolls by 2000 at most, with a button at its start.
fn long_view(_: &()) -> Element<'_, Msg> {
    let button = button(label("a")).on_press(Msg::Add).height(100.0);
    scrollable(column([
        button.into(),
        crate::widgets::Space::new(10.0, 2200.0).into(),
    ]))
    .into()
}

/// Draws whenever a frame is due, and tells where it is scrolled to after each.
fn frames<A: App>(ui: &mut UserInterface<A>, now: &mut Instant) -> Vec<f32> {
    let mut offsets = Vec::new();
    loop {
        ui.draw(&mut Scene::new());
        offsets.push(ui.layout_tree().offset);
        assert!(offsets.len() < 60, "it never rests: {offsets:?}");
        let Some(next) = ui.next_frame() else {
            return offsets;
        };
        *now = next;
        ui.set_clock(next);
    }
}

fn gliding() -> (UserInterface<Harness<()>>, Instant) {
    let mut ui = ui((), long_view);
    let now = Instant::now();
    ui.set_clock(now);
    ui.be_smooth();
    ui.draw(&mut Scene::new());
    (ui, now)
}

#[test]
fn a_notch_scrolls_over_several_frames_and_as_far_as_ever() {
    let (mut ui, mut now) = gliding();
    wheel(&mut ui, 50, 50, -1.0);
    assert!(ui.take_redraw());
    // Another frame at the same time takes nothing away.
    ui.draw(&mut Scene::new());
    ui.draw(&mut Scene::new());
    let offsets = frames(&mut ui, &mut now);
    assert!(offsets.len() > 4 && offsets.is_sorted(), "{offsets:?}");
    assert!((offsets[offsets.len() - 1] - 48.0).abs() < 1e-3);
    // It goes on where the wheel was turned, wherever the pointer goes.
    wheel(&mut ui, 50, 50, -2.0);
    ui.event(window::Event::PointerLeft);
    let offsets = frames(&mut ui, &mut now);
    assert!((offsets[offsets.len() - 1] - 144.0).abs() < 1e-3);
    // Also if it is over something else by then.
    wheel(&mut ui, 20, 50, 3.0);
    frames(&mut ui, &mut now);
    wheel(&mut ui, 20, 50, -1.0);
    assert_eq!(ui.cursor(), window::Cursor::Pointer);
    move_to(&mut ui, 50, 250);
    frames(&mut ui, &mut now);
    assert_eq!(ui.cursor(), window::Cursor::Default);
    // Nothing is asked for at the end.
    wheel(&mut ui, 50, 50, 100.0);
    let offsets = frames(&mut ui, &mut now);
    assert_eq!(offsets.last(), Some(&0.0));
    assert!(offsets.len() < 4, "it was there soon: {offsets:?}");
    wheel(&mut ui, 50, 50, 1.0);
    assert_eq!(frames(&mut ui, &mut now), [0.0]);
}

#[test]
fn the_wheel_scrolls_at_once_where_nothing_may_move_and_for_a_touchpad() {
    let offset = |change: fn(&mut UserInterface<Harness<()>>), notches| {
        let (mut ui, _) = gliding();
        change(&mut ui);
        wheel(&mut ui, 50, 50, notches);
        ui.draw(&mut Scene::new());
        assert_eq!(ui.next_frame(), None);
        ui.layout_tree().offset
    };
    assert_eq!(offset(|ui| ui.set_motion_welcome(false), -1.0), 48.0);
    assert_eq!(
        offset(|ui| ui.event(window::Event::Focused(false)), -1.0),
        48.0
    );
    assert_eq!(offset(|_| {}, -0.25), 12.0);
    // Also with a notch still on its way, which comes first.
    assert_eq!(offset(|ui| wheel(ui, 50, 50, -1.0), -0.25), 60.0);
    // Whoever holds something goes by where everything is.
    assert_eq!(offset(|ui| button_event(ui, true, 20, 50), -1.0), 48.0);
}

#[test]
fn the_app_can_keep_everything_still() {
    struct Still(std::cell::Cell<bool>);
    impl App for Still {
        type Message = Msg;
        fn update(&mut self, _: Msg, _: &mut AppCx<'_, Msg>) {}
        fn view(&self) -> Element<'_, Msg> {
            long_view(&())
        }
        fn may_move(&self) -> bool {
            self.0.get()
        }
    }
    let app = Still(std::cell::Cell::new(false));
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    let now = Instant::now();
    ui.set_clock(now);
    ui.be_smooth();
    ui.draw(&mut Scene::new());
    for (moves, offsets) in [(false, 48.0..48.1), (true, 48.1..95.0)] {
        ui.app().0.set(moves);
        ui.draw(&mut Scene::new());
        wheel(&mut ui, 50, 250, -1.0);
        ui.draw(&mut Scene::new());
        let offset = ui.layout_tree().offset;
        assert!(offsets.contains(&offset), "{moves}: {offset}");
        assert_eq!(ui.next_frame().is_some(), moves);
    }
}

/// The bar of what scrolls is wider while the pointer is on it, and only then: over the content it
/// would come and go with every button.
#[test]
fn a_scroll_bar_is_wide_only_under_the_pointer() {
    let (mut ui, mut now) = gliding();
    let mut width = |x| {
        move_to(&mut ui, x, 20);
        frames(&mut ui, &mut now);
        let background = Theme::DARK.background;
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        let mut canvas = Canvas::new(400, 300, background).expect("canvas");
        Renderer::new().render(&mut scene, &mut canvas, background);
        let empty = u32::from_be_bytes([0, background.r, background.g, background.b]);
        let is_drawn = |x: &u32| {
            canvas
                .pixel(*x, 12)
                .is_some_and(|it| it & 0xff_ffff != empty)
        };
        (380..400).filter(is_drawn).count()
    };
    let (away, on_bar, on_content) = (width(200), width(394), width(20));
    assert!(
        on_bar > away && away == on_content,
        "{away} {on_bar} {on_content}"
    );
}

/// A row, a check and a halo come and go over several frames, and are at once what they are at first.
#[test]
fn what_comes_and_goes_does_so_softly() {
    let views: [fn(&bool) -> Element<'_, Msg>; 2] = [
        |is_on| {
            let inside = Space::new(40.0, 40.0);
            container(inside)
                .halo(Theme::DARK.primary, 2.0, *is_on)
                .into()
        },
        |is_on| {
            let check = crate::widgets::checkbox("a", *is_on);
            check.on_toggle_maybe(Some(Msg::Add)).into()
        },
    ];
    for view in views {
        let mut ui = ui_with(false, view, |is_on, _| *is_on = !*is_on, (400, 300), 1.0);
        let mut now = Instant::now();
        ui.set_clock(now);
        ui.be_smooth();
        ui.draw(&mut Scene::new());
        assert_eq!(ui.next_frame(), None, "it is there at once");
        for _ in 0..2 {
            ui.update(Msg::Add);
            let count = frames(&mut ui, &mut now).len();
            assert!((4..20).contains(&count), "{count}");
        }
    }
}

#[test]
fn a_button_that_comes_back_is_not_as_the_pointer_left_it() {
    let mut ui = ui((), |()| quiet_row(false));
    let mut now = Instant::now();
    ui.be_smooth();
    let mut at = |x, y| {
        now += Duration::from_secs(1);
        ui.set_clock(now);
        move_to(&mut ui, x, y);
        ui.draw(&mut Scene::new());
        ui.next_frame().is_some()
    };
    assert!(!at(20, 10) && at(110, 10), "the button changes");
    assert!(!at(111, 10), "it has changed");
    assert!(at(20, 200), "the row goes softly");
    assert!(!at(20, 201), "nobody sees it any more");
    assert!(at(20, 10), "the row comes softly");
    // The row has only begun to. A fill that the button came back with would be seen at once.
    let background = Theme::DARK.background;
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let mut canvas = Canvas::new(400, 300, background).expect("canvas");
    Renderer::new().render(&mut scene, &mut canvas, background);
    let empty = u32::from_be_bytes([0, background.r, background.g, background.b]);
    let beside_text = canvas.pixel(106, 10).expect("in the window");
    assert_eq!(beside_text & 0xff_ffff, empty);
}

/// Two that scroll beside each other, and two below each other in one that does.
#[test]
fn a_notch_scrolls_only_what_it_was_turned_at() {
    fn inner<'a>(height: f32) -> Element<'a, Msg> {
        let inner = scrollable(Space::new(100.0, height + 30.0));
        inner.width(100.0).height(height).into()
    }
    let offsets = |ui: &mut UserInterface<Harness<()>>| {
        let root = ui.layout_tree();
        let content = &root.children()[0];
        let inner = content.children().iter().map(|it| it.offset);
        (root.offset, inner.collect::<Vec<_>>())
    };
    let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
    let start = |view| {
        let mut ui = ui((), view);
        let now = Instant::now();
        ui.set_clock(now);
        ui.be_smooth();
        ui.draw(&mut Scene::new());
        (ui, now)
    };
    let (mut ui, mut now) = start(|()| {
        let beside = |_| {
            let long = scrollable(Space::new(100.0, 2000.0));
            Element::from(long.width(100.0).height(200.0))
        };
        scrollable(row([0, 1].map(beside))).into()
    });
    wheel(&mut ui, 50, 50, -1.0);
    wheel(&mut ui, 150, 50, -1.0);
    frames(&mut ui, &mut now);
    let (outer, both) = offsets(&mut ui);
    assert!(outer == 0.0 && close(&both, &[48.0, 48.0]), "{both:?}");

    // The first one takes 30, and the second comes under the pointer while the outer one goes on.
    let nested = |(): &()| {
        let last = Space::new(100.0, 2000.0).into();
        scrollable(column([inner(100.0), inner(100.0), last])).into()
    };
    let (mut ui, mut now) = start(nested);
    wheel(&mut ui, 50, 50, -3.0);
    frames(&mut ui, &mut now);
    let (outer, both) = offsets(&mut ui);
    assert!(close(&[outer], &[114.0]), "{outer}");
    assert!(close(&both, &[30.0, 0.0]), "{both:?}");

    // One back turns at once, although it is turned at the second one.
    let (mut ui, mut now) = start(nested);
    wheel(&mut ui, 50, 50, -3.0);
    while offsets(&mut ui).0 < 60.0 {
        ui.draw(&mut Scene::new());
        now = ui.next_frame().expect("it goes on");
        ui.set_clock(now);
    }
    let turned = offsets(&mut ui).0;
    wheel(&mut ui, 50, 50, 1.0);
    let after = frames(&mut ui, &mut now);
    assert!(after.iter().all(|it| *it < turned), "{turned}: {after:?}");
}

#[test]
fn a_press_stops_the_wheel_and_a_key_comes_after_all_of_it() {
    let (mut ui, _) = gliding();
    wheel(&mut ui, 50, 50, -1.0);
    ui.draw(&mut Scene::new());
    let seen = ui.layout_tree().offset;
    assert!(seen > 0.0 && seen < 48.0);
    button_event(&mut ui, true, 50, 50);
    ui.draw(&mut Scene::new());
    assert_eq!((ui.layout_tree().offset, ui.next_frame()), (seen, None));

    type Then = fn(&mut UserInterface<Harness<()>>);
    let others: [(Then, f32); 4] = [
        (|ui| key(ui, Key::Shift, true), 48.0),
        // A window of another size has something else at that place.
        (
            |ui| {
                ui.event(window::Event::Resized {
                    width: 400,
                    height: 280,
                });
            },
            -1.0,
        ),
        (
            |ui| {
                let focus = AccessEvent::Action(NodeId::WINDOW, AccessAction::Focus);
                ui.event(window::Event::Access(focus));
            },
            48.0,
        ),
        // The motion ends in between, and a touchpad goes on.
        (
            |ui| {
                ui.set_motion_welcome(false);
                wheel(ui, 50, 50, -0.25);
            },
            60.0,
        ),
    ];
    for (then, offset) in others {
        let (mut ui, _) = gliding();
        wheel(&mut ui, 50, 50, -1.0);
        ui.draw(&mut Scene::new());
        let offset = if offset < 0.0 {
            ui.layout_tree().offset
        } else {
            offset
        };
        then(&mut ui);
        assert!((ui.layout_tree().offset - offset).abs() < 1e-3);
        ui.draw(&mut Scene::new());
        assert_eq!(ui.next_frame(), None);
    }
}

#[test]
fn a_key_scrolls_from_where_the_wheel_would_end() {
    let mut ui = ui((), |()| {
        let long = scrollable(Space::new(100.0, 2000.0));
        long.focusable(true).into()
    });
    ui.set_clock(Instant::now());
    ui.be_smooth();
    key(&mut ui, Key::Tab, false);
    wheel(&mut ui, 50, 50, -1.0);
    ui.draw(&mut Scene::new());
    key(&mut ui, Key::Home, false);
    ui.draw(&mut Scene::new());
    assert_eq!((ui.layout_tree().offset, ui.next_frame()), (0.0, None));
}

#[test]
fn a_button_changes_its_color_softly_and_only_a_press_at_once() {
    let mut ui = ui_with(
        ButtonStyle::Secondary,
        |style| {
            let button = button(Space::new(60.0, 20.0)).on_press(Msg::Exit);
            button.style(*style).into()
        },
        |style, _| *style = ButtonStyle::Danger,
        (400, 300),
        1.0,
    );
    let mut now = Instant::now();
    ui.set_clock(now);
    ui.be_smooth();
    let color = |ui: &mut UserInterface<Harness<ButtonStyle>>| {
        let (mut scene, behind) = (Scene::new(), Theme::DARK.background);
        ui.draw(&mut scene);
        let mut canvas = Canvas::new(400, 300, behind).expect("a canvas");
        Renderer::new().render(&mut scene, &mut canvas, behind);
        canvas.pixel(30, 10).expect("it is in there")
    };
    let rest = color(&mut ui);
    assert_eq!(ui.next_frame(), None, "the first one is there at once");
    move_to(&mut ui, 30, 10);
    let mut seen = vec![color(&mut ui)];
    assert_eq!(seen[0], rest);
    while let Some(next) = ui.next_frame() {
        now = next;
        ui.set_clock(now);
        seen.push(color(&mut ui));
    }
    let hovered = seen[seen.len() - 1];
    assert!(hovered != rest && (6..12).contains(&seen.len()), "{seen:?}");
    assert!(seen[2] != rest && seen[2] != hovered);
    button_event(&mut ui, true, 30, 10);
    let pressed = color(&mut ui);
    assert!(pressed != hovered && ui.next_frame().is_none());
    ui.event(window::Event::PointerCaptureLost);
    assert_eq!(color(&mut ui), hovered);
    let mut after = |ui: &mut UserInterface<Harness<ButtonStyle>>, ms| {
        now += Duration::from_millis(ms);
        ui.set_clock(now);
        color(ui)
    };
    // It turns round from where it is.
    move_to(&mut ui, 300, 200);
    assert_eq!(after(&mut ui, 0), hovered);
    let halfway = after(&mut ui, 40);
    move_to(&mut ui, 30, 10);
    assert_eq!(after(&mut ui, 0), halfway);
    assert!(halfway != hovered && halfway != rest);
    assert_eq!(after(&mut ui, 120), hovered);
    move_to(&mut ui, 300, 200);
    after(&mut ui, 0);
    let back = after(&mut ui, 40);
    assert!(back != hovered && back != rest);
    ui.set_motion_welcome(false);
    assert_eq!((after(&mut ui, 0), ui.next_frame()), (rest, None));
    // Text on another color could not be read on the way there.
    ui.set_motion_welcome(true);
    ui.update(Msg::Add);
    let danger = after(&mut ui, 0);
    assert!(danger != rest && ui.next_frame().is_none());
}
