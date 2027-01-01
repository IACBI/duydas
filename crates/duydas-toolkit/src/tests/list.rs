//! The virtual list. Rows are buttons of a set height with no padding, so a click at a point
//! presses the row drawn there and says which it is. The window is 400 by 300; a list that
//! overflows keeps 10 px at its right for the scroll bar.

use std::cell::Cell;
use std::time::{Duration, Instant};

use duydas_render::{Canvas, Renderer, Scene};
use duydas_sys::window::{self, Key};

use super::{Harness, Msg, click, fonts, frames, key, log, wheel};
use crate::event::{Event, Status};
use crate::widgets::{Jump, Space, button, column, container, text, virtual_list};
use crate::*;

#[derive(Debug, Default)]
struct Chat {
    /// Each row's id and height, oldest first.
    rows: Vec<(u32, f32)>,
    /// The next ids for older and newer rows.
    older: u32,
    newer: u32,
    jump: Option<(u64, Jump)>,
    follow: bool,
    estimate: f32,
    spacing: f32,
    /// Whether the list asks for older rows.
    ask: bool,
}

fn chat(count: u32, height: f32, follow: bool) -> Chat {
    Chat {
        rows: (0..count).map(|i| (1000 + i, height)).collect(),
        older: 999,
        newer: 1000 + count,
        jump: None,
        follow,
        estimate: 48.0,
        spacing: 0.0,
        ask: true,
    }
}

/// A button above a list of others, the third of which is to take focus.
fn one_takes_focus(rows: &[u32]) -> Element<'_, Msg> {
    let list = virtual_list(
        rows,
        |&id| id,
        |&id| {
            let name = button(text("row").size(16.0)).on_press(Msg::Press(id));
            if id == 2 { name.focus(1) } else { name }.into()
        },
    );
    let other = button(text("other").size(16.0)).on_press(Msg::Press(1000));
    column([other.into(), list.estimate(40.0).height(200.0).into()]).into()
}

#[test]
fn a_row_takes_focus_once_also_if_it_was_out_of_view_since() {
    let mut ui = super::ui((0..100).collect::<Vec<u32>>(), |rows| one_takes_focus(rows));
    ui.layout_tree();
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui), [Msg::Press(2)]);
    click(&mut ui, 10, 10);
    for notches in [-50.0, 50.0] {
        wheel(&mut ui, 10, 150, notches);
        ui.layout_tree();
    }
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui)[1..], [Msg::Press(1000), Msg::Press(1000)]);
}

fn apply(chat: &mut Chat, message: &Msg) {
    let Msg::Toggle(what) = message else {
        return;
    };
    let height = chat.rows.first().map_or(20.0, |r| r.1);
    match *what {
        "append" => {
            chat.rows.push((chat.newer, height));
            chat.newer += 1;
        }
        "prepend" => {
            for _ in 0..50 {
                chat.rows.insert(0, (chat.older, height));
                chat.older -= 1;
            }
        }
        "start" => chat.jump = Some((chat.jump.map_or(1, |j| j.0 + 1), Jump::start())),
        "end" => chat.jump = Some((chat.jump.map_or(1, |j| j.0 + 1), Jump::end())),
        "grow first" => chat.rows[0].1 = 1000.0,
        "shrink first" => chat.rows[0].1 = 20.0,
        "grow 1080" => chat.rows[80].1 = 290.0,
        "grow 1080, jump nowhere" => {
            chat.rows[80].1 = 290.0;
            chat.jump = Some((2, Jump::to(&7u32)));
        }
        "shrink 1080" => chat.rows[80].1 = 15.0,
        "remove the first ten" => drop(chat.rows.drain(..10)),
        "remove 1010" => chat.rows.retain(|row| row.0 != 1010),
        "keep ten" => chat.rows.truncate(10),
        "ask" => chat.ask = true,
        "estimate 100" => chat.estimate = 100.0,
        "prepend, jump nowhere" => {
            for _ in 0..50 {
                chat.rows.insert(0, (chat.older, height));
                chat.older -= 1;
            }
            chat.jump = Some((chat.jump.map_or(1, |j| j.0 + 1), Jump::to(&7u32)));
        }
        "spacing" => chat.spacing = 10.0,
        "unfollow and append" => {
            chat.follow = false;
            chat.rows.push((chat.newer, height));
            chat.newer += 1;
        }
        "middle" => {
            let id = chat.rows[chat.rows.len() / 2].0;
            chat.jump = Some((chat.jump.map_or(1, |j| j.0 + 1), Jump::to(&id)));
        }
        _ => {}
    }
}

fn list(chat: &Chat) -> Element<'_, Msg> {
    let mut list = virtual_list(
        &chat.rows,
        |row| row.0,
        |&(id, height)| {
            button(Space::new(Length::Fill, height))
                .padding(0.0)
                .width(Length::Fill)
                .on_press(Msg::Press(id))
                .into()
        },
    )
    .estimate(chat.estimate)
    .spacing(chat.spacing)
    .follow_end(chat.follow)
    .on_reach_end(Msg::Toggle("reached end"));
    if chat.ask {
        list = list.on_reach_start(Msg::Toggle("reached start"));
    }
    if let Some((revision, jump)) = chat.jump {
        list = list.jump(revision, jump);
    }
    list.into()
}

fn list_ui(chat: Chat) -> UserInterface<Harness<Chat>> {
    let app = Harness {
        state: chat,
        view: list,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.layout_tree();
    ui
}

/// Whoever asked for a place gets that one, whatever is left of a notch.
#[test]
fn a_jump_ends_what_the_wheel_has_left() {
    for (to, notches, at_top) in [("end", 2.0, 1185), ("start", -2.0, 1000)] {
        let mut ui = list_ui(chat(200, 20.0, to == "end"));
        let mut now = Instant::now();
        ui.set_clock(now);
        ui.be_smooth();
        ui.draw(&mut Scene::new());
        wheel(&mut ui, 50, 50, notches);
        ui.draw(&mut Scene::new());
        ui.update(Msg::Toggle(to));
        now += Duration::from_millis(16);
        ui.set_clock(now);
        frames(&mut ui, &mut now);
        assert_eq!(row_at(&mut ui, 0), Some(at_top), "{to}");
        assert_eq!(row_at(&mut ui, 299), Some(at_top + 14), "{to}");
    }
}

#[test]
fn a_notch_after_a_jump_scrolls_no_more_than_itself() {
    let turned = |notches: &[f32]| {
        let mut ui = list_ui(chat(200, 20.0, false));
        let mut now = Instant::now();
        ui.set_clock(now);
        ui.be_smooth();
        ui.draw(&mut Scene::new());
        for by in notches {
            // Not drawn again between the jump and the wheel.
            ui.update(Msg::Toggle("start"));
            wheel(&mut ui, 50, 50, *by);
        }
        frames(&mut ui, &mut now);
        (0..60)
            .step_by(4)
            .map(|y| row_at(&mut ui, y))
            .collect::<Vec<_>>()
    };
    assert_eq!(turned(&[-3.0, -1.0]), turned(&[-1.0]));
}

#[test]
fn a_jump_to_what_is_not_there_leaves_the_wheel_alone() {
    let turned = |change| {
        let mut ui = list_ui(chat(200, 20.0, false));
        let mut now = Instant::now();
        ui.set_clock(now);
        ui.be_smooth();
        ui.draw(&mut Scene::new());
        wheel(&mut ui, 50, 50, -3.0);
        ui.update(Msg::Toggle(change));
        frames(&mut ui, &mut now);
        (0..60)
            .step_by(4)
            .map(|y| row_at(&mut ui, y))
            .collect::<Vec<_>>()
    };
    let all_of_it = turned("grow 1080");
    assert_eq!(turned("grow 1080, jump nowhere"), all_of_it);
    assert_ne!(turned("start"), all_of_it);
}

/// The id of the row a click at `y` presses, if any.
fn row_at<S>(ui: &mut UserInterface<Harness<S>>, y: i32) -> Option<u32> {
    let before = log(ui).len();
    // Far enough apart to be no double click.
    ui.set_clock(Instant::now() + Duration::from_secs(before as u64));
    click(ui, 100, y);
    log(ui)[before..].iter().find_map(|m| match m {
        Msg::Press(id) => Some(*id),
        _ => None,
    })
}

#[test]
fn only_the_rows_near_the_view_are_built() {
    let mut ui = list_ui(chat(10_000, 20.0, true));
    let root = ui.layout_tree();
    // 300 px of view and 200 px of overscan above: 25 rows, the last one included.
    assert!(root.children().len() <= 30, "{}", root.children().len());
    assert!(root.children().len() >= 15, "{}", root.children().len());
}

#[test]
fn a_list_that_follows_its_end_starts_there_and_stays_there() {
    let mut ui = list_ui(chat(100, 20.0, true));
    assert_eq!(row_at(&mut ui, 299), Some(1099));
    assert_eq!(row_at(&mut ui, 0), Some(1085));
    ui.update(Msg::Toggle("append"));
    assert_eq!(row_at(&mut ui, 299), Some(1100));
}

#[test]
fn rows_measured_unlike_their_estimate_still_end_at_the_bottom() {
    let mut rows = chat(100, 20.0, true);
    rows.estimate = 90.0;
    let mut ui = list_ui(rows);
    assert_eq!(row_at(&mut ui, 299), Some(1099));
    assert_eq!(row_at(&mut ui, 0), Some(1085));
}

#[test]
fn a_short_list_that_follows_its_end_sits_at_the_bottom() {
    let mut ui = list_ui(chat(3, 20.0, true));
    assert_eq!(row_at(&mut ui, 299), Some(1002));
    assert_eq!(row_at(&mut ui, 245), Some(1000));
    assert_eq!(row_at(&mut ui, 100), None);
}

#[test]
fn rows_added_while_scrolled_up_leave_the_view_alone() {
    let mut ui = list_ui(chat(100, 20.0, true));
    // Three notches of 48 px up: 144 px.
    wheel(&mut ui, 100, 100, 3.0);
    let top = row_at(&mut ui, 5);
    let bottom = row_at(&mut ui, 295);
    assert_eq!(top, Some(1078));
    ui.update(Msg::Toggle("append"));
    ui.update(Msg::Toggle("prepend"));
    assert_eq!(row_at(&mut ui, 5), top);
    assert_eq!(row_at(&mut ui, 295), bottom);
}

/// Rows of which each has 50 px of space with a button of 20 px in it, which stays where it is
/// drawn whatever the row gets above or below it.
#[test]
fn what_is_at_the_views_top_stays_when_its_row_grows() {
    fn view(chat: &Chat) -> Element<'_, Msg> {
        let row = |&(id, height): &(u32, f32)| {
            let grown = if id == 1080 { height } else { 15.0 };
            let (above, below) = if chat.ask {
                (grown, 15.0)
            } else {
                (15.0, grown)
            };
            let button = button(Space::new(200.0, 20.0)).padding(0.0);
            let padding = Padding {
                top: above,
                bottom: below,
                ..Padding::ZERO
            };
            container(button.on_press(Msg::Press(id)))
                .padding(padding)
                .into()
        };
        virtual_list(&chat.rows, |row| row.0, row)
            .estimate(50.0)
            .follow_end(true)
            .into()
    }
    // How far the row is above the view's top, and what of it grows.
    for (cut, is_above, stays) in [
        (4.0, true, 1080),
        (4.0, false, 1080),
        (30.0, true, 1080),
        (30.0, false, 1080),
        // Of what is left there, nobody sees anything.
        (34.8, true, 1081),
        (40.0, false, 1081),
        (40.0, true, 1081),
    ] {
        let mut state = chat(100, 15.0, true);
        state.ask = is_above;
        let mut ui = twice_ui(state, view);
        ui.layout_tree();
        // The row is 1000 px above the content's end, the view 300 px high, and a notch 48.
        wheel(&mut ui, 10, 150, (1000.0 - 300.0 - cut) / 48.0);
        let top = |ui: &mut UserInterface<Harness<Chat>>| {
            let pixels = &mut (0..300);
            let top = pixels.find(|y| row_at(ui, *y) == Some(stays));
            (top, pixels.find(|y| row_at(ui, *y) != Some(stays)))
        };
        let before = top(&mut ui);
        assert!(before.0.is_some(), "{cut}");
        for change in ["grow 1080", "shrink 1080"] {
            ui.update(Msg::Toggle(change));
            assert_eq!(top(&mut ui), before, "{cut} {is_above} {change}");
        }
        // Also if it does so between the wheel's turn and the next layout.
        wheel(&mut ui, 10, 150, 0.25);
        let further = top(&mut ui);
        wheel(&mut ui, 10, 150, -0.25);
        ui.update(Msg::Toggle("grow 1080"));
        assert_eq!(top(&mut ui), before, "{cut} {is_above} at once");
        ui.update(Msg::Toggle("shrink 1080"));
        wheel(&mut ui, 10, 150, 0.25);
        assert_eq!(top(&mut ui), further, "{cut} {is_above} back");
    }
}

/// Rows with two parts, of which the first one of 1080 grows. Once the app jumped, the list is laid
/// out twice.
fn two_parts(chat: &Chat) -> Element<'_, Msg> {
    let list = virtual_list(
        &chat.rows,
        |row| row.0,
        |&(id, height)| {
            let part = |height| {
                let part = button(Space::new(200.0, height)).padding(0.0);
                part.on_press(Msg::Press(id)).into()
            };
            column([part(if id == 1080 { height } else { 15.0 }), part(35.0)]).into()
        },
    );
    let list = list.estimate(50.0).follow_end(true);
    match chat.jump {
        Some((revision, jump)) => Element::new(Twice {
            child: list.jump(revision, jump).into(),
            first: 300.0,
            second: 300.0,
            keep_first: false,
        }),
        None => list.into(),
    }
}

/// Where the row begins in the view.
fn first(ui: &mut UserInterface<Harness<Chat>>, id: u32) -> i32 {
    let first = (0..300).find(|y| row_at(ui, *y) == Some(id));
    first.expect("in view")
}

#[test]
fn a_row_that_the_view_does_not_cut_grows_below_its_top() {
    let mut ui = twice_ui(chat(100, 15.0, true), two_parts);
    ui.layout_tree();
    // It is cut, and then it is not.
    wheel(&mut ui, 10, 150, (1000.0 - 300.0 - 30.0) / 48.0);
    ui.layout_tree();
    wheel(&mut ui, 10, 150, 30.0 / 48.0);
    ui.layout_tree();
    assert_eq!(first(&mut ui, 1081), 50);
    ui.update(Msg::Toggle("grow 1080"));
    // The next one is out of view.
    assert_eq!([0, 299].map(|y| row_at(&mut ui, y)), [Some(1080); 2]);
}

#[test]
fn a_parent_that_lays_a_list_out_twice_does_not_move_what_is_read() {
    let mut chat = chat(100, 15.0, true);
    chat.jump = Some((1, Jump::end()));
    let mut ui = twice_ui(chat, two_parts);
    ui.layout_tree();
    wheel(&mut ui, 10, 150, (1000.0 - 300.0 - 30.0) / 48.0);
    ui.layout_tree();
    assert_eq!(first(&mut ui, 1081), 20);
    ui.update(Msg::Toggle("grow 1080, jump nowhere"));
    assert_eq!(first(&mut ui, 1081), 20);
}

/// The view can end up in what is below the last row's text, or below that row.
#[test]
fn the_last_row_is_the_first_in_view_where_nothing_comes_after_it() {
    fn below_text(chat: &Chat) -> Element<'_, Msg> {
        let padding = Padding {
            bottom: 400.0,
            ..Padding::ZERO
        };
        virtual_list(
            &chat.rows,
            |row| row.0,
            move |_| container(text("x")).padding(padding).into(),
        )
        .into()
    }
    fn below_row(chat: &Chat) -> Element<'_, Msg> {
        let padding = Padding {
            bottom: 400.0,
            ..Padding::ZERO
        };
        virtual_list(&chat.rows, |row| row.0, |_| text("x").into())
            .padding(padding)
            .into()
    }
    for view in [below_text as fn(&Chat) -> Element<'_, Msg>, below_row] {
        let mut ui = twice_ui(chat(3, 20.0, false), view);
        ui.layout_tree();
        wheel(&mut ui, 10, 150, -100.0);
        ui.layout_tree();
        let end = ui.layout_tree().children()[0].bounds();
        ui.update(Msg::Toggle("nothing"));
        assert_eq!(ui.layout_tree().children()[0].bounds(), end);
    }
}

/// Pictures are taller the more room they have.
#[test]
fn the_bars_column_stays_when_rows_only_fit_beside_it() {
    fn view(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(&chat.rows, |row| row.0, |_| Element::new(Square)).into()
    }
    let app = Harness {
        state: chat(1, 0.0, false),
        view,
        update: apply,
        log: Vec::new(),
    };
    // 400 px tall at a width of 400, and 390 at 390.
    let mut ui = UserInterface::new(app, fonts(), (400, 395), 1.0);
    for frame in 0..3 {
        SQUARES.set(0);
        let root = ui.layout_tree();
        assert_eq!(root.children()[0].size(), Size::new(390.0, 390.0));
        // What was found out once is not tried again.
        assert_eq!(SQUARES.get(), if frame == 0 { 2 } else { 1 });
        ui.update(Msg::Toggle("nothing"));
    }
    // With more room it goes, and with less the bar comes.
    for (height, width) in [(400, 400.0), (380, 390.0), (395, 390.0)] {
        ui.event(window::Event::Resized { width: 400, height });
        let root = ui.layout_tree();
        assert_eq!(root.children()[0].size().width, width, "{height}");
    }
}

thread_local! {
    /// How often a [`Square`] was laid out.
    static SQUARES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// As tall as it is wide.
struct Square;

impl Widget<Msg> for Square {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: Length::Fill,
            height: Length::Shrink,
        }
    }
    fn layout(&self, _cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        SQUARES.set(SQUARES.get() + 1);
        let width = limits.max().width;
        Node::new(Size::new(width, width))
    }
    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}
}

#[test]
fn older_rows_added_at_the_top_keep_the_view_there() {
    let mut ui = list_ui(chat(100, 20.0, false));
    assert_eq!(row_at(&mut ui, 5), Some(1000));
    ui.update(Msg::Toggle("prepend"));
    assert_eq!(row_at(&mut ui, 5), Some(1000));
    // The older rows are above, a scroll away.
    wheel(&mut ui, 100, 100, 1.0);
    assert_eq!(row_at(&mut ui, 5), Some(1000 - 48 / 20 - 1));
}

#[test]
fn scrolling_near_the_start_asks_for_more_once_until_it_leaves() {
    // Estimated right, so the rows not laid out yet take the room they will.
    let mut rows = chat(100, 20.0, true);
    rows.estimate = 20.0;
    let mut ui = list_ui(rows);
    let asked = |ui: &UserInterface<Harness<Chat>>| {
        log(ui)
            .iter()
            .filter(|m| **m == Msg::Toggle("reached start"))
            .count()
    };
    // 2000 px of rows, 300 in view: the view is within a screenful of the start once its top
    // is above 300.
    for _ in 0..30 {
        wheel(&mut ui, 100, 100, 1.0);
        super::frame(&mut ui);
    }
    assert_eq!(asked(&ui), 1);
    ui.update(Msg::Toggle("prepend"));
    // A thousand px more above: away from the start without scrolling.
    for _ in 0..30 {
        wheel(&mut ui, 100, 100, 1.0);
        super::frame(&mut ui);
    }
    assert_eq!(asked(&ui), 2);
}

/// The first rows are gone, and may come again, while the view never was away from the start.
#[test]
fn another_first_row_asks_for_more_again() {
    let mut ui = list_ui(chat(100, 20.0, false));
    for (change, count_of) in [("", 1), ("append", 1), ("remove the first ten", 2)] {
        ui.update(Msg::Toggle(change));
        for _ in 0..3 {
            wheel(&mut ui, 100, 100, 1.0);
            super::frame(&mut ui);
        }
        assert_eq!(count(&ui, "reached start"), count_of, "{change}");
    }
}

#[test]
fn jumps_happen_once_for_each_revision() {
    let mut ui = list_ui(chat(1000, 20.0, true));
    ui.update(Msg::Toggle("start"));
    assert_eq!(row_at(&mut ui, 5), Some(1000));
    // Scrolling after the jump is not undone by the same revision.
    wheel(&mut ui, 100, 100, -1.0);
    assert_eq!(row_at(&mut ui, 5), Some(1002));
    ui.update(Msg::Toggle("middle"));
    // Row 1500 centred: its 20 px from 140 to 160.
    assert_eq!(row_at(&mut ui, 150), Some(1500));
    ui.update(Msg::Toggle("end"));
    assert_eq!(row_at(&mut ui, 299), Some(1999));
    ui.update(Msg::Toggle("append"));
    assert_eq!(row_at(&mut ui, 299), Some(2000), "following the end again");
}

#[test]
fn far_down_a_long_list_rows_are_hit_where_they_are_drawn() {
    // Rows of 7.3 px: a hundred thousand of them reach 730,000 px, where f32 offsets step by
    // a sixteenth of a pixel.
    let mut rows = chat(100_000, 7.3, true);
    rows.estimate = 7.3;
    let mut ui = list_ui(rows);
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    // Rows sit exactly one after another, so far down as here.
    let root = ui.layout_tree();
    for pair in root.children().windows(2) {
        let gap = pair[1].bounds().y - pair[0].bounds().y;
        assert!((gap - 7.3).abs() < 0.01, "{gap}");
    }
    // The last row ends on the view's last pixel.
    assert_eq!(row_at(&mut ui, 299), Some(100_999));
    let id = row_at(&mut ui, 292);
    assert!(matches!(id, Some(100_998 | 100_999)), "{id:?}");
}

#[test]
fn a_row_keeps_its_focus_while_rows_come_and_go_around_it() {
    let mut ui = list_ui(chat(100, 20.0, true));
    assert_eq!(row_at(&mut ui, 150), Some(1092));
    let focused = ui.focused();
    assert!(focused.is_some());
    ui.update(Msg::Toggle("prepend"));
    ui.update(Msg::Toggle("append"));
    assert_eq!(ui.focused(), focused);
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui).last(), Some(&Msg::Press(1092)));
}

#[test]
fn tab_brings_the_row_it_focuses_into_view() {
    let mut ui = list_ui(chat(100, 20.0, true));
    // The first focusable row built is in the overscan, above the view.
    key(&mut ui, Key::Tab, false);
    let visible = ui.focused_visible().expect("a focused row");
    assert!(
        visible.y0 >= 0 && visible.y1 <= 300 && !visible.is_empty(),
        "{visible:?}"
    );
    key(&mut ui, Key::Enter, false);
    let pressed = log(&ui).last().cloned();
    assert!(matches!(pressed, Some(Msg::Press(_))), "{pressed:?}");
    // It stays in view: the end the list was following does not take it back.
    let visible = ui.focused_visible().expect("a focused row");
    assert!(
        visible.y0 >= 0 && visible.y1 <= 300 && !visible.is_empty(),
        "{visible:?}"
    );
}

#[test]
fn dragging_the_thumb_to_the_top_shows_the_first_row() {
    let mut ui = list_ui(chat(1000, 20.0, true));
    super::move_to(&mut ui, 395, 295);
    super::button_event(&mut ui, true, 395, 295);
    super::move_to(&mut ui, 395, -500);
    super::button_event(&mut ui, false, 395, -500);
    assert_eq!(row_at(&mut ui, 5), Some(1000));
}

#[test]
fn scrolling_moves_pixels_and_older_rows_cost_none() {
    let mut ui = list_ui(chat(500, 20.0, true));
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    let mut frame = |ui: &mut UserInterface<Harness<Chat>>| {
        ui.draw(&mut scene);
        renderer.render(&mut scene, &mut canvas, Theme::DARK.background)
    };
    assert!(frame(&mut ui).full);
    wheel(&mut ui, 100, 100, 1.0);
    let scrolled = frame(&mut ui);
    assert!(scrolled.scrolled > 0, "{scrolled:?}");
    assert!(scrolled.repainted < 400 * 300 / 2, "{scrolled:?}");
    ui.update(Msg::Toggle("prepend"));
    let prepended = frame(&mut ui);
    // The rows in view keep their content coordinates: nothing to move, nothing to paint but
    // the scroll bar's thumb, which got shorter.
    assert_eq!(prepended.scrolled, 0, "{prepended:?}");
    assert!(prepended.repainted <= 10 * 300, "{prepended:?}");
}

#[test]
fn empty_lists_and_repeated_keys_are_fine() {
    let mut ui = list_ui(chat(0, 20.0, true));
    assert_eq!(row_at(&mut ui, 299), None);
    ui.update(Msg::Toggle("middle-of-nothing"));
    let mut repeated = chat(5, 20.0, false);
    for row in &mut repeated.rows {
        row.0 = 7;
    }
    let mut ui = list_ui(repeated);
    assert_eq!(row_at(&mut ui, 5), Some(7));
    assert_eq!(row_at(&mut ui, 95), Some(7));
}

#[test]
fn rows_out_of_reach_are_not_laid_out_however_low_they_were_thought_to_be() {
    /// Rows of 400 px in a view of 300, thought to be 48.
    #[derive(Debug)]
    struct Tall {
        rows: Vec<u32>,
        follow: bool,
        asked: Cell<usize>,
    }
    fn view(tall: &Tall) -> Element<'_, Msg> {
        let asked = &tall.asked;
        virtual_list(
            &tall.rows,
            |&id| id,
            |_| {
                asked.set(asked.get() + 1);
                Space::new(Length::Fill, 400.0).into()
            },
        )
        .follow_end(tall.follow)
        .into()
    }
    for follow in [false, true] {
        let tall = Tall {
            rows: (0..100).collect(),
            follow,
            asked: Cell::new(0),
        };
        let mut ui = super::ui(tall, view);
        ui.layout_tree();
        let first = ui.app().state.asked.take();
        // Twice, as the scroll bar takes some of the width.
        assert!((1..=4).contains(&first), "{first} rows to start with");
        wheel(&mut ui, 10, 150, if follow { 50.0 } else { -50.0 });
        ui.layout_tree();
        let after = ui.app().state.asked.take();
        assert!((1..=6).contains(&after), "{after} rows after a jump");
    }
}

#[test]
fn a_row_is_found_whatever_came_and_went_around_it() {
    #[derive(Debug, Default)]
    struct Changing {
        rows: Vec<u32>,
        next: u32,
        random: u32,
        goal: u32,
        jumps: u64,
    }
    impl Changing {
        fn below(&mut self, most: usize) -> usize {
            self.random = self
                .random
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            (self.random >> 8) as usize % most
        }
    }
    fn change(state: &mut Changing, message: &Msg) {
        if *message != Msg::Add {
            return;
        }
        for _ in 0..=state.below(3) {
            let at = state.below(state.rows.len() + 1);
            let many = 1 + state.below(20);
            match state.below(4) {
                0 if state.rows.len() > 60 => drop(state.rows.drain(at.min(30)..at.min(30) + many)),
                1 => {
                    let moved = state.rows.remove(at / 2);
                    state.rows.insert(at.min(state.rows.len()), moved);
                }
                2 => state.rows.extend(state.next..state.next + 5),
                _ => drop(state.rows.splice(at..at, state.next..state.next + 5)),
            }
            state.next += 5;
        }
        // So far from both ends that it can be in the middle of the view.
        let at = 8 + state.below(state.rows.len() - 16);
        state.goal = state.rows[at];
        state.jumps += 1;
    }
    fn view(state: &Changing) -> Element<'_, Msg> {
        virtual_list(
            &state.rows,
            |&id| id,
            |&id| {
                button(Space::new(Length::Fill, 20.0 + 10.0 * (id % 7) as f32))
                    .padding(0.0)
                    .width(Length::Fill)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .jump(state.jumps, Jump::to(&state.goal))
        .into()
    }
    let state = Changing {
        rows: (0..40).collect(),
        next: 40,
        ..Changing::default()
    };
    let mut ui = super::ui_with(state, view, change, (400, 300), 1.0);
    for round in 0..200 {
        ui.update(Msg::Add);
        let goal = ui.app().state.goal;
        assert_eq!(row_at(&mut ui, 150), Some(goal), "round {round}");
    }
}

#[test]
fn rows_wrap_again_at_a_new_width_and_the_end_stays_in_view() {
    fn wrapped(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, _)| {
                button(text("aaaa aaaa aaaa aaaa aaaa aaaa aaaa").size(16.0))
                    .padding(0.0)
                    .width(Length::Fill)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .follow_end(true)
        .into()
    }
    let app = Harness {
        state: chat(200, 0.0, true),
        view: wrapped,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    assert_eq!(row_at(&mut ui, 299), Some(1199));
    // At 150 px wide, each row's 34 characters take three lines.
    ui.event(window::Event::Resized {
        width: 150,
        height: 300,
    });
    assert_eq!(row_at(&mut ui, 299), Some(1199));
    assert_eq!(row_at(&mut ui, 300 - 72 - 1), Some(1198));
}

#[test]
fn a_list_inside_a_column_takes_the_room_left() {
    fn framed(chat: &Chat) -> Element<'_, Msg> {
        column([Space::new(10.0, 100.0).into(), list(chat)])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
    let app = Harness {
        state: chat(100, 20.0, true),
        view: framed,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    assert_eq!(row_at(&mut ui, 299), Some(1099));
    assert_eq!(row_at(&mut ui, 101), Some(1090));
    assert_eq!(row_at(&mut ui, 50), None);
}

#[test]
fn scrolling_repaints_what_comes_into_view_and_matches_a_full_redraw() {
    // Rows of heights that never repeat in step with the wheel, so a picture drawn from the
    // wrong place cannot look right by chance.
    let mut rows = chat(2000, 20.0, true);
    for row in &mut rows.rows {
        row.1 = 14.0 + (row.0 * 7 % 23) as f32;
    }
    rows.estimate = 25.0;
    let mut ui = list_ui(rows);
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    let mut repainted = 0;
    for step in 0..20 {
        // Over the scroll bar's column, so no row is hovered; one step of a fraction of a
        // pixel's worth of notches, and a page of older rows on the way.
        let notches = if step == 10 { 7.3 / 48.0 } else { 1.0 };
        wheel(&mut ui, 395, 100, notches);
        if step == 15 {
            ui.update(Msg::Toggle("prepend"));
        }
        ui.draw(&mut scene);
        repainted += renderer
            .render(&mut scene, &mut canvas, Theme::DARK.background)
            .repainted;
        let mut full = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
        let mut again = Scene::new();
        ui.draw(&mut again);
        Renderer::new().render(&mut again, &mut full, Theme::DARK.background);
        assert!(full.pixels() == canvas.pixels(), "step {step}");
    }
    // About the 48 rows of pixels each step brings into view, 390 wide: 19 steps of them is
    // 360,000. Content coordinates that moved with the view would repaint it all instead.
    assert!(repainted < 600_000, "{repainted}");
}

#[test]
fn dragging_the_thumb_into_older_rows_asks_for_more_again() {
    let mut rows = chat(100, 20.0, true);
    rows.estimate = 20.0;
    let mut ui = list_ui(rows);
    let asked = |ui: &UserInterface<Harness<Chat>>| {
        log(ui)
            .iter()
            .filter(|m| **m == Msg::Toggle("reached start"))
            .count()
    };
    super::move_to(&mut ui, 395, 295);
    super::button_event(&mut ui, true, 395, 295);
    super::move_to(&mut ui, 395, -500);
    super::frame(&mut ui);
    assert_eq!(asked(&ui), 1);
    // The app adds a page, which takes the view away from the start while the thumb is held;
    // dragging on to the top again asks again.
    ui.update(Msg::Toggle("prepend"));
    super::move_to(&mut ui, 395, -600);
    super::frame(&mut ui);
    assert_eq!(asked(&ui), 2);
    super::button_event(&mut ui, false, 395, -600);
}

#[test]
fn the_first_layout_already_keeps_the_scroll_bars_column() {
    let app = Harness {
        state: chat(100, 20.0, true),
        view: list,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    let root = ui.layout_tree();
    assert!(
        root.children()
            .iter()
            .all(|row| row.bounds().width == 390.0)
    );
}

fn count(ui: &UserInterface<Harness<Chat>>, message: &'static str) -> usize {
    log(ui)
        .iter()
        .filter(|m| **m == Msg::Toggle(message))
        .count()
}

/// Lays its child out at two heights and keeps one of the nodes, as a parent that tries a
/// layout before settling on another may.
struct Twice<'a> {
    child: Element<'a, Msg>,
    first: f32,
    second: f32,
    keep_first: bool,
}

impl Widget<Msg> for Twice<'_> {
    fn layout(&self, cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        let id = cx.child_id(&self.child);
        let at = |height: f32| Limits::exact(Size::new(400.0, height));
        let first = cx.layout_child(id, &self.child, &at(self.first));
        let second = cx.layout_child(id, &self.child, &at(self.second));
        let kept = if self.keep_first { first } else { second };
        Node::with_children(Size::new(400.0, 300.0), vec![kept])
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        cx.draw_child(&self.child, &node.children()[0]);
    }

    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        cx.forward(std::slice::from_ref(&self.child), node.children(), event)
    }
}

fn twice_ui(
    chat: Chat,
    view: for<'a> fn(&'a Chat) -> Element<'a, Msg>,
) -> UserInterface<Harness<Chat>> {
    let app = Harness {
        state: chat,
        view,
        update: apply,
        log: Vec::new(),
    };
    UserInterface::new(app, fonts(), (400, 300), 1.0)
}

#[test]
fn the_rows_in_view_are_laid_out_however_wrong_the_estimate() {
    let mut rows = chat(100, 20.0, false);
    rows.estimate = 1000.0;
    let mut ui = twice_ui(rows, list);
    // From the very first layout, the rows reach the view's bottom.
    let root = ui.layout_tree();
    let bottom = root
        .children()
        .iter()
        .map(|row| row.bounds().bottom())
        .fold(0.0, f32::max);
    assert!(bottom - root.offset >= 300.0, "{}", bottom - root.offset);
    assert_eq!(row_at(&mut ui, 5), Some(1000));
    assert_eq!(row_at(&mut ui, 295), Some(1014));
}

#[test]
fn a_first_row_of_no_height_is_laid_out_again_when_it_grows() {
    let mut rows = chat(100, 20.0, false);
    rows.rows[0].1 = 0.0;
    let mut ui = list_ui(rows);
    assert_eq!(row_at(&mut ui, 5), Some(1001));
    ui.update(Msg::Toggle("grow first"));
    // The view keeps the first row it showed; the one that grew is above it now.
    assert_eq!(row_at(&mut ui, 5), Some(1001));
    wheel(&mut ui, 100, 100, 1.0);
    assert_eq!(row_at(&mut ui, 5), Some(1000));
}

#[test]
fn a_parent_keeping_an_earlier_layout_gets_that_layouts_rows() {
    fn view(chat: &Chat) -> Element<'_, Msg> {
        Element::new(Twice {
            child: list(chat),
            first: 100.0,
            second: 300.0,
            keep_first: true,
        })
    }
    let mut ui = twice_ui(chat(100, 20.0, true), view);
    assert_eq!(row_at(&mut ui, 99), Some(1099));
    assert_eq!(row_at(&mut ui, 5), Some(1095));
}

#[test]
fn every_layout_of_a_view_makes_its_jump() {
    fn view(chat: &Chat) -> Element<'_, Msg> {
        Element::new(Twice {
            child: list(chat),
            first: 300.0,
            second: 100.0,
            keep_first: false,
        })
    }
    let mut ui = twice_ui(chat(100, 20.0, true), view);
    ui.update(Msg::Toggle("middle"));
    // Row 1050 centred in the 100 px kept: from 40 to 60.
    assert_eq!(row_at(&mut ui, 50), Some(1050));
}

#[test]
fn scrolling_a_fraction_of_a_pixel_away_from_the_end_stays_scrolled() {
    let mut ui = list_ui(chat(100, 20.0, true));
    let at_end = ui.layout_tree().offset;
    for _ in 0..8 {
        wheel(&mut ui, 100, 100, 0.25 / 48.0);
    }
    assert!((ui.layout_tree().offset - (at_end - 2.0)).abs() < 1e-3);
}

#[test]
fn a_list_that_stops_following_its_end_does_not_go_there_again() {
    let mut ui = list_ui(chat(100, 20.0, true));
    ui.update(Msg::Toggle("unfollow and append"));
    assert_eq!(row_at(&mut ui, 299), Some(1099));
}

#[test]
fn a_view_whose_top_is_in_a_gap_keeps_the_next_row_when_the_one_above_goes() {
    let mut rows = chat(100, 20.0, false);
    rows.spacing = 20.0;
    rows.estimate = 20.0;
    let mut ui = list_ui(rows);
    // Rows every 40 px: down 430, the view's top is 10 px into the gap after row 10, and row
    // 11 starts 10 px down.
    wheel(&mut ui, 100, 100, -430.0 / 48.0);
    assert_eq!(row_at(&mut ui, 15), Some(1011));
    ui.update(Msg::Toggle("remove 1010"));
    assert_eq!(row_at(&mut ui, 15), Some(1011));
}

#[test]
fn new_spacing_reaches_rows_never_laid_out() {
    let mut rows = chat(100, 20.0, false);
    rows.estimate = 20.0;
    let mut ui = list_ui(rows);
    ui.update(Msg::Toggle("spacing"));
    let root = ui.layout_tree();
    // A hundred rows of 20 px and 99 gaps of 10.
    let content = root.extent.expect("an extent") - root.offset;
    assert!((content - 2990.0).abs() < 0.01, "{content}");
}

#[test]
fn the_scroll_bar_is_not_kept_for_rows_that_fit_without_it() {
    fn wrapping(chat: &Chat) -> Element<'_, Msg> {
        // Eleven words of 32 px with spaces of 4: 392 px, one line at 400, two at 390.
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, _)| {
                button(text("aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa").size(16.0))
                    .padding(0.0)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .into()
    }
    let mut ui = twice_ui(chat(10, 0.0, false), wrapping);
    let root = ui.layout_tree();
    assert!(root.children().iter().all(|row| row.size().height == 24.0));
    assert_eq!(root.clip.map(|c| c.width), Some(400.0));
    // Twenty rows overflow, with the bar's column or without. Ten again fit without it,
    // though at the width the bar leaves they wrap and would overflow.
    let mut ui = twice_ui(chat(20, 0.0, false), wrapping);
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(390.0));
    ui.update(Msg::Toggle("keep ten"));
    let root = ui.layout_tree();
    assert_eq!(root.clip.map(|c| c.width), Some(400.0));
    assert!(root.children().iter().all(|row| row.size().height == 24.0));
}

#[test]
fn far_down_the_last_row_ends_on_the_views_last_pixel() {
    let mut rows = chat(4113, 255.2, true);
    rows.estimate = 255.2;
    let mut ui = list_ui(rows);
    assert_eq!(row_at(&mut ui, 299), Some(5112));
}

#[test]
fn a_shrinking_list_is_as_tall_as_its_rows() {
    fn short(chat: &Chat) -> Element<'_, Msg> {
        column([
            virtual_list(
                &chat.rows,
                |row| row.0,
                |&(id, height)| {
                    button(Space::new(Length::Fill, height))
                        .padding(0.0)
                        .width(Length::Fill)
                        .on_press(Msg::Press(id))
                        .into()
                },
            )
            .height(Length::Shrink)
            .into(),
            button(Space::new(Length::Fill, 40.0))
                .padding(0.0)
                .width(Length::Fill)
                .on_press(Msg::Press(7))
                .into(),
        ])
        .width(Length::Fill)
        .into()
    }
    let mut ui = twice_ui(chat(1, 20.0, false), short);
    // From the first layout, before any row was measured.
    assert_eq!(ui.layout_tree().children()[1].bounds().y, 20.0);
    assert_eq!(row_at(&mut ui, 10), Some(1000));
    assert_eq!(row_at(&mut ui, 40), Some(7));
}

#[test]
fn a_row_that_leaves_the_built_range_on_the_way_comes_back_afresh() {
    /// A row that counts its layouts in its state, and says the count when pressed.
    struct Counted(f32);
    impl Widget<Msg> for Counted {
        fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
            *cx.state::<u32>() += 1;
            Node::new(Size::new(limits.max().width, self.0))
        }
        fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}
        fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
            match event {
                Event::PointerPressed { .. } => {
                    let count = *cx.state::<u32>(node);
                    cx.publish(Msg::Press(count));
                    Status::Captured
                }
                _ => Status::Ignored,
            }
        }
    }
    fn counted(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(_, height)| Element::new(Counted(height)),
        )
        .estimate(20.0)
        .into()
    }
    let app = Harness {
        state: chat(100, 20.0, false),
        view: counted,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    // Row 10, from 200 to 220, laid out by each event and frame.
    let mut before = 0;
    for _ in 0..6 {
        before = row_at(&mut ui, 210).expect("a count");
    }
    // The first row grows past the view and the built range for one layout, then shrinks.
    ui.update(Msg::Toggle("grow first"));
    ui.layout_tree();
    ui.update(Msg::Toggle("shrink first"));
    let after = row_at(&mut ui, 210).expect("a count");
    assert!(after < before, "{after} after {before}");
}

#[test]
fn tab_shows_a_row_whole_at_a_fraction_of_a_pixel() {
    fn fractional(chat: &Chat) -> Element<'_, Msg> {
        column([virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, height)| {
                button(Space::new(Length::Fill, height))
                    .padding(0.0)
                    .width(Length::Fill)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .estimate(20.125)
        .height(100.25)
        .into()])
        .width(Length::Fill)
        .into()
    }
    let mut ui = twice_ui(chat(20, 20.125, false), fractional);
    for _ in 0..5 {
        key(&mut ui, Key::Tab, false);
    }
    let visible = ui.focused_visible().expect("a focused row");
    assert!(visible.height() >= 20, "{visible:?}");
}

#[test]
fn scrolling_away_from_the_end_does_not_say_the_end_was_reached() {
    let mut ui = list_ui(chat(100, 20.0, true));
    wheel(&mut ui, 100, 100, 1.0);
    super::frame(&mut ui);
    assert_eq!(count(&ui, "reached end"), 0);
    wheel(&mut ui, 100, 100, -1.0);
    super::frame(&mut ui);
    assert_eq!(count(&ui, "reached end"), 1);
}

#[test]
fn a_list_that_counts_its_revisions_still_sees_new_rows() {
    fn counted(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, height)| {
                button(Space::new(Length::Fill, height))
                    .padding(0.0)
                    .width(Length::Fill)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .revision(chat.newer.into())
        .follow_end(true)
        .into()
    }
    let mut ui = twice_ui(chat(100, 20.0, true), counted);
    assert_eq!(row_at(&mut ui, 299), Some(1099));
    ui.update(Msg::Toggle("append"));
    assert_eq!(row_at(&mut ui, 299), Some(1100));
    // Pages of older rows do not change this revision, but they change the length.
    ui.update(Msg::Toggle("prepend"));
    assert_eq!(row_at(&mut ui, 299), Some(1100));
}

/// A row of a set height, which says its id when pressed, so a press alone tells which row the
/// layout of that moment put there.
struct Pressable {
    id: u32,
    height: f32,
}

impl Widget<Msg> for Pressable {
    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        *cx.state::<u32>() += 1;
        // The first row is much taller when narrow, as wrapped text would be.
        let narrow = limits.max().width < 300.0;
        let height = if self.id == 1000 && narrow {
            600.0
        } else {
            self.height
        };
        Node::new(Size::new(limits.max().width, height))
    }
    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}
    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        match event {
            Event::PointerPressed { .. } => {
                let count = *cx.state::<u32>(node);
                cx.publish(Msg::Ime(self.id, count.to_string()));
                Status::Captured
            }
            _ => Status::Ignored,
        }
    }
}

fn pressables(chat: &Chat) -> Element<'_, Msg> {
    virtual_list(
        &chat.rows,
        |row| row.0,
        |&(id, height)| Element::new(Pressable { id, height }),
    )
    .estimate(20.0)
    .follow_end(chat.follow)
    .into()
}

/// The id and layout count of the row a press at `y` reaches.
fn press_at(ui: &mut UserInterface<Harness<Chat>>, y: i32) -> Option<(u32, u32)> {
    let before = log(ui).len();
    super::move_to(ui, 100, y);
    super::button_event(ui, true, 100, y);
    super::button_event(ui, false, 100, y);
    log(ui)[before..].iter().find_map(|m| match m {
        Msg::Ime(id, count) => Some((*id, count.parse().unwrap_or(0))),
        _ => None,
    })
}

/// Lays its child out twice, at these sizes, and keeps one of the nodes.
struct Sized<'a> {
    child: Element<'a, Msg>,
    first: Size,
    second: Size,
    keep_first: bool,
}

impl Widget<Msg> for Sized<'_> {
    fn layout(&self, cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        let id = cx.child_id(&self.child);
        let first = cx.layout_child(id, &self.child, &Limits::exact(self.first));
        let second = cx.layout_child(id, &self.child, &Limits::exact(self.second));
        let kept = if self.keep_first { first } else { second };
        Node::with_children(Size::new(400.0, 300.0), vec![kept])
    }
    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        cx.draw_child(&self.child, &node.children()[0]);
    }
    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        cx.forward(std::slice::from_ref(&self.child), node.children(), event)
    }
}

/// 200 px below the start, that is near in the one that is 300 px high, and not in the other.
#[test]
fn the_layout_that_is_drawn_says_whether_an_end_is_near() {
    fn view(chat: &Chat, (first, second): (f32, f32)) -> Element<'_, Msg> {
        Element::new(Sized {
            child: list(chat),
            first: Size::new(400.0, first),
            second: Size::new(400.0, second),
            keep_first: true,
        })
    }
    let high: fn(&Chat) -> Element<'_, Msg> = |chat| view(chat, (300.0, 100.0));
    let low: fn(&Chat) -> Element<'_, Msg> = |chat| view(chat, (100.0, 300.0));
    for (view, told) in [(high, 1), (low, 0)] {
        let mut rows = chat(100, 20.0, false);
        rows.estimate = 20.0;
        let mut ui = twice_ui(rows, view);
        wheel(&mut ui, 50, 50, -248.0 / 48.0);
        super::frame(&mut ui);
        wheel(&mut ui, 50, 50, 1.0);
        super::frame(&mut ui);
        assert_eq!(row_at(&mut ui, 1), Some(1010));
        assert_eq!(count(&ui, "reached start"), told);
        // It is still as near, or comes near now.
        wheel(&mut ui, 50, 50, if told == 1 { 1.0 } else { 120.0 / 48.0 });
        super::frame(&mut ui);
        assert_eq!(count(&ui, "reached start"), 1);
    }
}

/// Publishes whenever it is told that it was drawn.
struct Told;

impl Widget<Msg> for Told {
    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        cx.tell_when_drawn();
        Node::new(limits.max())
    }
    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}
    fn event(&self, cx: &mut EventCx<'_, Msg>, _node: &Node, event: &Event) -> Status {
        if *event == Event::Drawn {
            cx.publish(Msg::Add);
        }
        Status::Ignored
    }
}

#[test]
fn a_widget_hears_once_that_it_was_drawn() {
    let view: fn(&Chat) -> Element<'_, Msg> = |_| {
        Element::new(Sized {
            child: Element::new(Told),
            first: Size::new(400.0, 300.0),
            second: Size::new(400.0, 100.0),
            keep_first: false,
        })
    };
    let mut ui = twice_ui(chat(1, 20.0, false), view);
    super::frame(&mut ui);
    assert_eq!(log(&ui), [Msg::Add]);
}

#[test]
fn rows_the_last_layout_shows_keep_their_state_whatever_the_layouts_before() {
    // The parent tries the list narrow, where the first row is 600 px tall and the rest are
    // left out, then keeps it wide, where row 5 shows.
    fn view(chat: &Chat) -> Element<'_, Msg> {
        Element::new(Sized {
            child: pressables(chat),
            first: Size::new(200.0, 100.0),
            second: Size::new(400.0, 300.0),
            keep_first: false,
        })
    }
    let mut ui = twice_ui(chat(100, 20.0, false), view);
    let mut count = 0;
    for _ in 0..4 {
        let (id, seen) = press_at(&mut ui, 110).expect("a row");
        assert_eq!(id, 1005);
        count = seen;
    }
    assert!(count >= 4, "{count}");
}

#[test]
fn what_only_an_earlier_layout_showed_keeps_no_state() {
    // In a scrollable 100 px tall, the 120 px row overflows: the scrollable lays the list out
    // at 400 px, where the row lays out its child, then at 390, where it does not.
    fn view(chat: &Chat) -> Element<'_, Msg> {
        crate::widgets::scrollable(
            virtual_list(
                &chat.rows,
                |row| row.0,
                |&(id, _)| {
                    Element::new(OnlyWide {
                        child: Element::new(Pressable { id, height: 20.0 }),
                    })
                },
            )
            .estimate(120.0),
        )
        .into()
    }
    let app = Harness {
        state: chat(1, 120.0, false),
        view,
        update: apply,
        log: Vec::new(),
    };
    // One pass, whose layout at 400 px is not the one kept; the next is at the new size.
    let mut ui = UserInterface::new(app, fonts(), (400, 100), 1.0);
    ui.layout_tree();
    ui.event(window::Event::Resized {
        width: 400,
        height: 150,
    });
    // Its first showing in a layout kept: one layout, for the press.
    assert_eq!(press_at(&mut ui, 10), Some((1000, 1)));
}

#[test]
fn the_wheel_scrolls_from_where_the_kept_layout_put_the_view() {
    fn view(chat: &Chat) -> Element<'_, Msg> {
        Element::new(Sized {
            child: pressables(chat),
            first: Size::new(400.0, 100.0),
            second: Size::new(400.0, 300.0),
            keep_first: true,
        })
    }
    let mut ui = twice_ui(chat(100, 20.0, true), view);
    assert_eq!(press_at(&mut ui, 99).map(|p| p.0), Some(1099));
    // From 1,900 down, 48 up: the view's bottom at 1,952, in row 97.
    wheel(&mut ui, 100, 50, 1.0);
    super::move_to(&mut ui, 100, 99);
    let before = log(&ui).len();
    super::button_event(&mut ui, true, 100, 99);
    let pressed = log(&ui)[before..].iter().find_map(|m| match m {
        Msg::Ime(id, _) => Some(*id),
        _ => None,
    });
    assert_eq!(pressed, Some(1097));
}

#[test]
fn a_jump_to_a_missing_row_leaves_the_view_where_it_was() {
    let mut rows = chat(100, 20.0, false);
    rows.estimate = 20.0;
    let mut ui = list_ui(rows);
    wheel(&mut ui, 100, 100, -200.0 / 48.0);
    assert_eq!(row_at(&mut ui, 5), Some(1010));
    ui.update(Msg::Toggle("prepend, jump nowhere"));
    assert_eq!(row_at(&mut ui, 5), Some(1010));
}

#[test]
fn a_list_with_room_to_spare_takes_only_what_its_rows_need() {
    fn narrow(chat: &Chat) -> Element<'_, Msg> {
        crate::widgets::row([virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, height)| {
                button(Space::new(50.0, height))
                    .padding(0.0)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .width(Length::Shrink)
        .into()])
        .into()
    }
    let mut ui = twice_ui(chat(1, 20.0, false), narrow);
    assert_eq!(ui.layout_tree().children()[0].size().width, 50.0);
    fn unbounded(chat: &Chat) -> Element<'_, Msg> {
        crate::widgets::scrollable(column([list(chat)]).width(Length::Fill)).into()
    }
    let mut ui = twice_ui(chat(1, 20.0, false), unbounded);
    let root = ui.layout_tree();
    assert_eq!(root.children()[0].children()[0].size().height, 20.0);
}

#[test]
fn home_at_the_start_still_asks_for_more() {
    fn focusable(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(_, height)| Space::new(Length::Fill, height).into(),
        )
        .focusable(true)
        .on_reach_start(Msg::Toggle("reached start"))
        .into()
    }
    let mut ui = twice_ui(chat(100, 20.0, false), focusable);
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Home, false);
    super::frame(&mut ui);
    assert_eq!(count(&ui, "reached start"), 1);
}

#[test]
fn a_message_set_later_is_sent_at_the_next_attempt() {
    let mut rows = chat(100, 20.0, false);
    rows.ask = false;
    let mut ui = list_ui(rows);
    wheel(&mut ui, 100, 100, 1.0);
    super::frame(&mut ui);
    ui.update(Msg::Toggle("ask"));
    wheel(&mut ui, 100, 100, 1.0);
    super::frame(&mut ui);
    assert_eq!(count(&ui, "reached start"), 1);
}

#[test]
fn far_down_a_long_list_a_fraction_of_a_pixel_still_scrolls() {
    let mut rows = chat(100_000, 200.0, true);
    rows.estimate = 200.0;
    let mut ui = list_ui(rows);
    let before = ui.layout_tree().offset;
    for _ in 0..4 {
        wheel(&mut ui, 100, 100, 0.25 / 48.0);
    }
    let after = ui.layout_tree().offset;
    assert!((before - after - 1.0).abs() < 0.01, "{before} {after}");
}

#[test]
fn rows_of_awkward_heights_end_on_the_views_last_pixel() {
    for count in [2, 3, 40, 401, 4_001] {
        let mut rows = chat(count, 15.001, true);
        for (i, row) in rows.rows.iter_mut().enumerate() {
            if i % 2 == 1 {
                row.1 = 24.496;
            }
        }
        rows.estimate = 20.0;
        let app = Harness {
            state: rows,
            view: list,
            update: apply,
            log: Vec::new(),
        };
        let mut ui = UserInterface::new(app, fonts(), (400, 30), 1.0);
        assert_eq!(row_at(&mut ui, 29), Some(999 + count), "{count} rows");
    }
}

#[test]
fn tab_shows_a_row_whole_where_no_pixel_is_spare() {
    fn tight(chat: &Chat) -> Element<'_, Msg> {
        column([virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, height)| {
                button(Space::new(Length::Fill, height))
                    .padding(0.0)
                    .width(Length::Fill)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .estimate(30.0)
        .height(30.375)
        .into()])
        .width(Length::Fill)
        .into()
    }
    let mut rows = chat(3, 30.0, false);
    rows.rows[0].1 = 30.625;
    rows.rows[2].1 = 100.0;
    let mut ui = twice_ui(rows, tight);
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Tab, false);
    let visible = ui.focused_visible().expect("a focused row");
    assert_eq!(visible.height(), 30, "{visible:?}");
}

#[test]
fn a_new_estimate_reaches_rows_never_measured() {
    let mut rows = chat(40, 20.0, false);
    rows.estimate = 20.0;
    let mut ui = list_ui(rows);
    ui.update(Msg::Toggle("estimate 100"));
    let root = ui.layout_tree();
    let content = root.extent.expect("an extent") - root.offset;
    // The 26 rows laid out so far, to 200 px below the view, are 20 px; the other 14 count as
    // 100.
    assert!(
        (content - (26.0 * 20.0 + 14.0 * 100.0)).abs() < 0.01,
        "{content}"
    );
}

/// Lays out a child, a row that counts its layouts, only when it gets 400 px.
struct OnlyWide {
    child: Element<'static, Msg>,
}

impl Widget<Msg> for OnlyWide {
    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let width = limits.max().width;
        let children = if width >= 400.0 {
            let id = cx.child_id(&self.child);
            vec![cx.layout_child(id, &self.child, &Limits::exact(Size::new(width, 20.0)))]
        } else {
            Vec::new()
        };
        Node::with_children(Size::new(width, 120.0), children)
    }
    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}
    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        cx.forward(std::slice::from_ref(&self.child), node.children(), event)
    }
}

#[test]
fn what_an_attempt_without_the_bar_laid_out_keeps_no_state() {
    fn view(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, _)| {
                Element::new(OnlyWide {
                    child: Element::new(Pressable { id, height: 20.0 }),
                })
            },
        )
        .estimate(120.0)
        .into()
    }
    let app = Harness {
        state: chat(1, 120.0, false),
        view,
        update: apply,
        log: Vec::new(),
    };
    // 120 px in 100: the bar is needed, and with it the row leaves its child out.
    let mut ui = UserInterface::new(app, fonts(), (400, 100), 1.0);
    ui.layout_tree();
    ui.event(window::Event::Resized {
        width: 400,
        height: 150,
    });
    // Its first showing: one layout, for the press.
    assert_eq!(press_at(&mut ui, 10), Some((1000, 1)));
}

#[test]
fn a_taller_view_drops_a_bar_the_rows_no_longer_need() {
    fn wrapping(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, _)| {
                button(text("aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa").size(16.0))
                    .padding(0.0)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .into()
    }
    let app = Harness {
        state: chat(10, 0.0, false),
        view: wrapping,
        update: apply,
        log: Vec::new(),
    };
    // Ten rows of 24 px at 400 overflow 200; at 390 they wrap to 48.
    let mut ui = UserInterface::new(app, fonts(), (400, 200), 1.0);
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(390.0));
    ui.event(window::Event::Resized {
        width: 400,
        height: 300,
    });
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(400.0));
}

#[test]
fn a_shrinking_list_holds_its_rows_to_the_last_fraction() {
    fn short(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(_, height)| Space::new(Length::Fill, height).into(),
        )
        .height(Length::Shrink)
        .into()
    }
    let mut rows = chat(2, 20.0, false);
    rows.rows[1].1 = 20.1;
    let mut ui = twice_ui(rows, short);
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(400.0));
}

#[test]
fn tab_shows_a_row_whole_from_a_fraction_of_a_pixel_down() {
    fn tight(chat: &Chat) -> Element<'_, Msg> {
        column([virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, height)| {
                button(Space::new(Length::Fill, height))
                    .padding(0.0)
                    .width(Length::Fill)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .estimate(30.0)
        .height(30.25)
        .into()])
        .width(Length::Fill)
        .into()
    }
    let mut rows = chat(3, 30.0, false);
    rows.rows[0].1 = 30.625;
    rows.rows[2].1 = 100.0;
    let mut ui = twice_ui(rows, tight);
    key(&mut ui, Key::Tab, false);
    wheel(&mut ui, 100, 10, -30.4375 / 48.0);
    key(&mut ui, Key::Tab, false);
    let visible = ui.focused_visible().expect("a focused row");
    assert_eq!(visible.height(), 30, "{visible:?}");
}

#[test]
fn the_last_row_reaches_the_bottom_below_a_fraction_of_a_pixel() {
    fn lowered(chat: &Chat) -> Element<'_, Msg> {
        column([
            Space::new(10.0, 1.0 / 256.0).into(),
            virtual_list(
                &chat.rows,
                |row| row.0,
                |&(id, height)| {
                    button(Space::new(Length::Fill, height))
                        .padding(0.0)
                        .width(Length::Fill)
                        .on_press(Msg::Press(id))
                        .into()
                },
            )
            .estimate(20.0)
            .height(30.0)
            .follow_end(true)
            .into(),
        ])
        .width(Length::Fill)
        .into()
    }
    let mut rows = chat(2, 20.0, true);
    rows.rows[1].1 = 20.0 + 63.0 / 128.0;
    let mut ui = twice_ui(rows, lowered);
    assert_eq!(row_at(&mut ui, 29), Some(1001));
}

#[test]
fn a_thumb_dragged_across_says_no_end_was_reached() {
    let mut rows = chat(3, 50.0, false);
    rows.estimate = 50.0;
    let app = Harness {
        state: rows,
        view: list,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 100), 1.0);
    ui.layout_tree();
    super::move_to(&mut ui, 395, 10);
    super::button_event(&mut ui, true, 395, 10);
    super::move_to(&mut ui, 300, 10);
    super::frame(&mut ui);
    super::button_event(&mut ui, false, 300, 10);
    super::frame(&mut ui);
    assert_eq!(count(&ui, "reached end"), 0);
}

#[test]
fn a_taller_view_drops_the_bar_of_a_list_laid_out_whole() {
    fn one(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, _)| Element::new(Tall { id }),
        )
        .into()
    }
    /// 90 px tall at 400 px wide, 230 px narrower.
    struct Tall {
        id: u32,
    }
    impl Widget<Msg> for Tall {
        fn layout(&self, _cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
            let width = limits.max().width;
            let _ = self.id;
            Node::new(Size::new(width, if width >= 400.0 { 90.0 } else { 230.0 }))
        }
        fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}
    }
    let app = Harness {
        state: chat(1, 90.0, false),
        view: one,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 80), 1.0);
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(390.0));
    ui.event(window::Event::Resized {
        width: 400,
        height: 100,
    });
    assert_eq!(ui.layout_tree().clip.map(|c| c.width), Some(400.0));
}

#[test]
fn a_thumb_moved_across_at_any_offset_says_no_end_was_reached() {
    let mut rows = chat(3, 50.0, false);
    rows.rows[0].1 = 35.0;
    rows.rows[2].1 = 65.0;
    rows.estimate = 50.0;
    let app = Harness {
        state: rows,
        view: list,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 100), 1.0);
    ui.update(Msg::Toggle("middle"));
    ui.layout_tree();
    let thumb_top = 10;
    super::move_to(&mut ui, 395, thumb_top + 5);
    super::button_event(&mut ui, true, 395, thumb_top + 5);
    for x in [380, 300, 200] {
        super::move_to(&mut ui, x, thumb_top + 5);
        super::frame(&mut ui);
    }
    super::button_event(&mut ui, false, 200, thumb_top + 5);
    super::frame(&mut ui);
    assert_eq!(count(&ui, "reached end"), 0);
}

#[test]
fn spacing_after_the_last_row_never_overflows_a_list_that_fits() {
    fn spaced(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(_, height)| Space::new(Length::Fill, height).into(),
        )
        .spacing(0.3)
        .height(Length::Shrink)
        .into()
    }
    let mut ui = twice_ui(chat(1, 100.0, false), spaced);
    let root = ui.layout_tree();
    assert_eq!(root.size().height, 100.0);
    assert_eq!(root.clip.map(|c| c.width), Some(400.0));
}

#[test]
fn rows_that_fit_start_at_the_views_top_pixel() {
    fn short(chat: &Chat) -> Element<'_, Msg> {
        virtual_list(
            &chat.rows,
            |row| row.0,
            |&(id, height)| {
                button(Space::new(Length::Fill, height))
                    .padding(0.0)
                    .width(Length::Fill)
                    .on_press(Msg::Press(id))
                    .into()
            },
        )
        .height(Length::Shrink)
        .into()
    }
    let mut ui = twice_ui(chat(1, 40.0 + 127.0 / 256.0, false), short);
    assert_eq!(ui.layout_tree().scroll, 0);
    assert_eq!(row_at(&mut ui, 0), Some(1000));
}

#[test]
fn the_last_row_reaches_its_padding_below_a_fraction_of_a_pixel() {
    fn padded(chat: &Chat) -> Element<'_, Msg> {
        column([
            Space::new(10.0, 1.0 / 256.0).into(),
            virtual_list(
                &chat.rows,
                |row| row.0,
                |&(id, height)| {
                    button(Space::new(Length::Fill, height))
                        .padding(0.0)
                        .width(Length::Fill)
                        .on_press(Msg::Press(id))
                        .into()
                },
            )
            .estimate(20.0)
            .padding(Padding {
                bottom: 1.0,
                ..Padding::all(0.0)
            })
            .height(30.0)
            .follow_end(true)
            .into(),
        ])
        .width(Length::Fill)
        .into()
    }
    let mut rows = chat(2, 20.0, true);
    rows.rows[1].1 = 20.0 + 63.0 / 128.0;
    let mut ui = twice_ui(rows, padded);
    // The last pixel row is the padding; the one above it, the last row.
    assert_eq!(row_at(&mut ui, 28), Some(1001));
    assert_eq!(row_at(&mut ui, 29), None);
}

#[test]
fn tab_down_the_list_scrolls_the_least_that_shows_the_row() {
    let mut ui = list_ui(chat(100, 20.0, false));
    // Rows of 20 px in 300: the sixteenth, from 300 to 320, is the first below the view.
    for _ in 0..16 {
        key(&mut ui, Key::Tab, false);
    }
    let visible = ui.focused_visible().expect("a focused row");
    // At the view's bottom, with a pixel to spare and 4 for the ring.
    assert_eq!((visible.y0, visible.y1), (275, 295), "{visible:?}");
}
