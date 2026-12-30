//! Pop-ups and the pick list. Text is 16 px of the box font: a narrow character is 8 px wide, a
//! space 4 px, a line 24 px tall. A pick list is padded 8 px by 12 px and keeps 16 px for its
//! arrow, so with "three" as its widest option it is 80 by 40; its menu has a row of 40 px for
//! each option, 4 px inside its border at the top and the bottom.

use duydas_render::{Canvas, Renderer, Scene};
use duydas_sys::access::{Action as AccessAction, Event as AccessEvent, NodeId as AccessId, Role};
use duydas_sys::window::{self, Key, KeyEvent, Modifiers};

use super::{Harness, Msg, button_event, click, fonts, key, label, log, move_to, wheel};
use crate::event::{Event, PointerButton, Status};
use crate::widgets::{
    Space, button, column, container, horizontal_space, pick_list, row, scrollable,
};
use crate::*;

#[derive(Debug, Default)]
struct Picker {
    options: Vec<&'static str>,
    selected: Option<&'static str>,
    hidden: bool,
    replaced: bool,
    numbers: bool,
}

fn apply(picker: &mut Picker, message: &Msg) {
    match message {
        Msg::Pick(option) => picker.selected = Some(option),
        Msg::Toggle("hide") => picker.hidden = !picker.hidden,
        Msg::Toggle("replace") => picker.replaced = !picker.replaced,
        Msg::Toggle("numbers") => picker.numbers = !picker.numbers,
        _ => {}
    }
}

#[test]
fn a_pick_list_takes_the_keys_when_shown_and_not_again() {
    fn view(picker: &Picker) -> Element<'_, Msg> {
        let list = pick_list(&picker.options, picker.selected, Msg::Pick);
        let list = list.focus(u64::from(picker.numbers));
        let list = picker.hidden.then(|| Element::from(list).key("list"));
        let first = button(super::label("a")).on_press(Msg::Toggle("hide"));
        let last = button(super::label("b"))
            .on_press(Msg::Toggle("hide"))
            .focus(0);
        let last = picker.replaced.then(|| Element::from(last).key("last"));
        let first = [Element::from(first).key("first")].into_iter();
        let all = first.chain(list).chain(last);
        column(all).into()
    }
    let mut ui = picker_ui(&WORDS, None, view, 1.0);
    plain(&mut ui, Key::Tab);
    let first = ui.focused().expect("the button");
    plain(&mut ui, Key::Enter);
    ui.layout_tree();
    let list = ui.focused().expect("the pick list");
    assert_ne!(list, first);
    assert_eq!(popup(&mut ui), None);
    // The user may go elsewhere.
    plain(&mut ui, Key::Tab);
    ui.layout_tree();
    assert_eq!(ui.focused(), Some(first));
    ui.update(Msg::Toggle("numbers"));
    ui.layout_tree();
    assert_eq!(ui.focused(), Some(list), "it is asked anew");
    // Another one asks later, and keeps the keys.
    ui.update(Msg::Toggle("replace"));
    for _ in 0..2 {
        ui.layout_tree();
        assert!(![Some(list), Some(first), None].contains(&ui.focused()));
    }
}

const WORDS: [&str; 3] = ["one", "two", "three"];
const NUMBERS: [u32; 3] = [1, 2, 3];
const ITEMS: [&str; 20] = [
    "item 00", "item 01", "item 02", "item 03", "item 04", "item 05", "item 06", "item 07",
    "item 08", "item 09", "item 10", "item 11", "item 12", "item 13", "item 14", "item 15",
    "item 16", "item 17", "item 18", "item 19",
];

fn picker_ui(
    options: &[&'static str],
    selected: Option<&'static str>,
    view: for<'a> fn(&'a Picker) -> Element<'a, Msg>,
    scale: f32,
) -> UserInterface<Harness<Picker>> {
    let size = ((400.0 * scale) as u32, (300.0 * scale) as u32);
    sized_ui(options, selected, view, size, scale)
}

fn sized_ui(
    options: &[&'static str],
    selected: Option<&'static str>,
    view: for<'a> fn(&'a Picker) -> Element<'a, Msg>,
    size: (u32, u32),
    scale: f32,
) -> UserInterface<Harness<Picker>> {
    let app = Harness {
        state: Picker {
            options: options.to_vec(),
            selected,
            ..Picker::default()
        },
        view,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), size, scale);
    ui.layout_tree();
    ui
}

fn picker(p: &Picker) -> Element<'_, Msg> {
    if p.hidden {
        return Space::new(80.0, 40.0).into();
    }
    if p.replaced {
        return button(label("pick")).on_press(Msg::Press(2)).into();
    }
    if p.numbers {
        return pick_list(&NUMBERS, None, Msg::Press).size(16.0).into();
    }
    pick_list(&p.options, p.selected, Msg::Pick)
        .size(16.0)
        .into()
}

/// The pick list at the top left, a button beside it, a swatch of the surface color after
/// that (at 144, 0), and a button under it, where its menu opens.
fn standard(p: &Picker) -> Element<'_, Msg> {
    column([
        row([
            picker(p),
            button(label("side")).on_press(Msg::Press(1)).into(),
            container(Space::new(20.0, 20.0))
                .background(Theme::DARK.surface)
                .into(),
        ])
        .into(),
        button(label("under")).on_press(Msg::Press(0)).into(),
    ])
    .into()
}

fn popup(ui: &mut UserInterface<Harness<Picker>>) -> Option<Rect> {
    ui.popup_tree().map(|node| node.bounds())
}

fn press_key<A: App>(ui: &mut UserInterface<A>, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        ui.event(window::Event::Key(KeyEvent {
            key,
            scancode: 0,
            pressed,
            repeat: false,
            modifiers,
        }));
    }
}

fn plain<A: App>(ui: &mut UserInterface<A>, k: Key) {
    key(ui, k, false);
}

#[test]
fn a_click_opens_the_menu_below_and_a_click_on_an_option_picks_it() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    assert_eq!(popup(&mut ui), None);
    click(&mut ui, 10, 20);
    assert_eq!(popup(&mut ui), Some(Rect::new(0.0, 40.0, 80.0, 128.0)));
    // The second row: 84 to 124.
    click(&mut ui, 20, 104);
    assert_eq!(log(&ui), [Msg::Pick("two")]);
    assert_eq!(ui.app().state.selected, Some("two"));
    assert_eq!(popup(&mut ui), None);
}

#[test]
fn the_menu_sits_below_the_pick_list_at_any_scale() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.5);
    click(&mut ui, 15, 30);
    assert_eq!(popup(&mut ui), Some(Rect::new(0.0, 40.0, 80.0, 128.0)));
}

#[test]
fn a_click_outside_the_menu_only_closes_it() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    click(&mut ui, 10, 20);
    // On the button beside the pick list: the menu closes, the button is not clicked.
    click(&mut ui, 100, 20);
    assert_eq!(popup(&mut ui), None);
    assert!(log(&ui).is_empty(), "{:?}", log(&ui));
    click(&mut ui, 100, 20);
    assert_eq!(log(&ui), [Msg::Press(1)]);
}

#[test]
fn what_is_under_the_menu_is_neither_hovered_nor_clicked() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    move_to(&mut ui, 20, 60);
    let under = ui.hovered();
    assert!(under.is_some(), "the button under the menu's place");
    click(&mut ui, 10, 20);
    move_to(&mut ui, 20, 60);
    let menu = ui.popup_tree().map(|node| node.id());
    assert_eq!(ui.hovered(), menu);
    // Beside the menu, over the button there: nothing is hovered while the menu is open.
    move_to(&mut ui, 100, 20);
    assert_eq!(ui.hovered(), None);
    click(&mut ui, 20, 60);
    assert_eq!(log(&ui), [Msg::Pick("one")]);
    move_to(&mut ui, 100, 20);
    assert!(ui.hovered().is_some());
}

#[test]
fn the_menu_is_drawn_above_everything() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    let mut frame = |ui: &mut UserInterface<Harness<Picker>>, canvas: &mut Canvas| {
        ui.draw(&mut scene);
        renderer.render(&mut scene, canvas, Theme::DARK.background);
    };
    frame(&mut ui, &mut canvas);
    let at = |canvas: &Canvas, x: usize, y: usize| canvas.pixels()[y * 400 + x];
    let swatch = at(&canvas, 150, 10);
    // Inside the button under where the menu opens, right of its label.
    assert_ne!(at(&canvas, 60, 60), swatch);
    click(&mut ui, 10, 20);
    frame(&mut ui, &mut canvas);
    // The menu's first row, right of its text: the menu's surface, not the button.
    assert_eq!(at(&canvas, 60, 60), swatch);
    // Closed again, the button shows.
    plain(&mut ui, Key::Escape);
    frame(&mut ui, &mut canvas);
    assert_ne!(at(&canvas, 60, 60), swatch);
}

#[test]
fn the_keyboard_opens_moves_picks_and_closes() {
    let mut ui = picker_ui(&WORDS, Some("two"), standard, 1.0);
    plain(&mut ui, Key::Tab);
    plain(&mut ui, Key::ArrowDown);
    assert!(popup(&mut ui).is_some());
    // The menu opens on the selected option: one down is the third.
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui), [Msg::Pick("three")]);
    assert_eq!(popup(&mut ui), None);
    // Escape closes without picking.
    plain(&mut ui, Key::Space);
    assert!(popup(&mut ui).is_some());
    plain(&mut ui, Key::Escape);
    assert_eq!(popup(&mut ui), None);
    // Alt with an arrow opens and closes it too.
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    press_key(&mut ui, Key::ArrowDown, alt);
    assert!(popup(&mut ui).is_some());
    press_key(&mut ui, Key::ArrowUp, alt);
    assert_eq!(popup(&mut ui), None);
    // Home, End and the ends of the list.
    plain(&mut ui, Key::Enter);
    plain(&mut ui, Key::Home);
    plain(&mut ui, Key::ArrowUp);
    plain(&mut ui, Key::Enter);
    plain(&mut ui, Key::Enter);
    plain(&mut ui, Key::End);
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::Space);
    assert_eq!(
        &log(&ui)[1..],
        [Msg::Pick("one"), Msg::Pick("three")],
        "no wrapping at the ends"
    );
}

#[test]
fn tab_closes_the_menu_without_picking_and_moves_focus_on() {
    let mut ui = picker_ui(&WORDS, Some("two"), standard, 1.0);
    plain(&mut ui, Key::Tab);
    let picker = ui.focused();
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::Tab);
    assert_eq!(popup(&mut ui), None);
    assert!(ui.focused().is_some() && ui.focused() != picker);
    assert!(log(&ui).is_empty());
    // Enter now goes to the button focus moved to.
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui), [Msg::Press(1)]);
}

#[test]
fn a_reopened_menu_starts_again_at_the_selected_option() {
    let mut ui = picker_ui(&WORDS, Some("two"), standard, 1.0);
    plain(&mut ui, Key::Tab);
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::Escape);
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui), [Msg::Pick("two")]);
}

#[test]
fn the_pointer_moves_the_highlight_and_keys_go_on_from_it() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    click(&mut ui, 10, 20);
    move_to(&mut ui, 20, 64);
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui), [Msg::Pick("two")]);
}

#[test]
fn pressing_on_the_pick_list_and_releasing_over_an_option_picks_it() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    move_to(&mut ui, 10, 20);
    button_event(&mut ui, true, 10, 20);
    move_to(&mut ui, 20, 144);
    button_event(&mut ui, false, 20, 144);
    assert_eq!(log(&ui), [Msg::Pick("three")]);
}

#[test]
fn the_menu_opens_above_where_there_is_more_room_and_stays_inside_the_window() {
    fn bottom_right(p: &Picker) -> Element<'_, Msg> {
        column([
            Space::new(Length::Fill, Length::Fill).into(),
            row([
                horizontal_space().into(),
                pick_list(&p.options, p.selected, Msg::Pick)
                    .size(16.0)
                    .width(60.0)
                    .into(),
            ])
            .width(Length::Fill)
            .into(),
        ])
        .height(Length::Fill)
        .into()
    }
    // 15 narrow characters and 3 spaces: 132 px, so the menu is 156 wide.
    let mut ui = picker_ui(&["a very long option"], None, bottom_right, 1.0);
    click(&mut ui, 370, 280);
    assert_eq!(
        popup(&mut ui),
        Some(Rect::new(400.0 - 156.0, 260.0 - 48.0, 156.0, 48.0))
    );
}

#[test]
fn a_long_menu_scrolls_with_the_wheel_and_its_thumb() {
    // The pick list is 92 wide; the menu fills the 260 px below it, rows in 252 of them, with
    // a 10 px track at its right.
    let mut ui = picker_ui(&ITEMS, None, standard, 1.0);
    click(&mut ui, 10, 20);
    assert_eq!(popup(&mut ui), Some(Rect::new(0.0, 40.0, 92.0, 260.0)));
    wheel(&mut ui, 20, 100, -1.0);
    // Scrolled 48: 50 is 54 into the rows, in the second.
    click(&mut ui, 20, 50);
    assert_eq!(log(&ui), [Msg::Pick("item 01")]);
    // Drag the thumb past the end: the rows scroll their 800 - 252 = 548 px.
    click(&mut ui, 10, 20);
    move_to(&mut ui, 87, 50);
    button_event(&mut ui, true, 87, 50);
    move_to(&mut ui, 87, 400);
    button_event(&mut ui, false, 87, 400);
    assert!(popup(&mut ui).is_some(), "dragging the thumb picks nothing");
    click(&mut ui, 20, 50);
    assert_eq!(log(&ui)[1..], [Msg::Pick("item 13")]);
}

#[test]
fn the_wheel_outside_the_menu_closes_it_and_scrolls_nothing() {
    fn scrolled(p: &Picker) -> Element<'_, Msg> {
        scrollable(column([
            Space::new(10.0, 100.0).into(),
            picker(p),
            Space::new(10.0, 400.0).into(),
        ]))
        .height(300.0)
        .into()
    }
    let mut ui = picker_ui(&WORDS, None, scrolled, 1.0);
    wheel(&mut ui, 10, 10, -1.0);
    assert_eq!(ui.layout_tree().scroll, 48);
    // The pick list shows at 52 to 92: the menu opens below where it shows.
    click(&mut ui, 10, 70);
    assert_eq!(popup(&mut ui).map(|r| r.y), Some(92.0));
    wheel(&mut ui, 300, 250, -1.0);
    assert_eq!(popup(&mut ui), None);
    assert_eq!(ui.layout_tree().scroll, 48);
    // Over a menu that has nothing to scroll it does not get to the page either.
    click(&mut ui, 10, 70);
    let menu = popup(&mut ui).expect("the menu");
    let (x, y) = (menu.x as i32 + 5, menu.y as i32 + 5);
    wheel(&mut ui, x, y, -1.0);
    assert!(popup(&mut ui).is_some());
    assert_eq!(ui.layout_tree().scroll, 48);
}

#[test]
fn the_menu_closes_when_its_pick_list_leaves_or_the_window_loses_focus() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    click(&mut ui, 10, 20);
    ui.event(window::Event::Focused(false));
    assert_eq!(popup(&mut ui), None);
    ui.event(window::Event::Focused(true));
    click(&mut ui, 10, 20);
    ui.update(Msg::Toggle("hide"));
    assert_eq!(popup(&mut ui), None);
    ui.update(Msg::Toggle("hide"));
    assert_eq!(
        popup(&mut ui),
        None,
        "a pick list back in its place starts closed"
    );
}

#[test]
fn a_widget_of_another_type_in_the_slot_does_not_inherit_the_menu() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    click(&mut ui, 10, 20);
    ui.update(Msg::Toggle("replace"));
    assert_eq!(popup(&mut ui), None);
    ui.update(Msg::Toggle("replace"));
    assert_eq!(popup(&mut ui), None);
    // Nor does a pick list of another type, which would have a menu to show.
    click(&mut ui, 10, 20);
    assert!(popup(&mut ui).is_some());
    ui.update(Msg::Toggle("numbers"));
    assert_eq!(popup(&mut ui), None);
}

#[test]
fn a_pick_list_without_options_opens_nothing() {
    let mut ui = picker_ui(&[], None, standard, 1.0);
    click(&mut ui, 10, 20);
    plain(&mut ui, Key::ArrowDown);
    assert_eq!(popup(&mut ui), None);
}

/// A focusable widget whose pop-up holds a button: the toolkit's pop-ups hold any widget. It may
/// take Tab itself, as an editor that indents would.
struct Opener {
    takes_tab: bool,
}

impl Widget<Msg> for Opener {
    fn layout(&self, _cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        Node::new(Size::new(40.0, 40.0)).interest(Interest {
            focusable: true,
            ..Interest::default()
        })
    }

    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}

    fn event(&self, cx: &mut EventCx<'_, Msg>, node: &Node, event: &Event) -> Status {
        match event {
            Event::PointerPressed {
                button: PointerButton::Left,
                ..
            } => {
                cx.open_popup(node);
                Status::Captured
            }
            Event::Key(key) if self.takes_tab && cx.is_target(node) && key.key == Key::Tab => {
                Status::Captured
            }
            _ => Status::Ignored,
        }
    }

    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, Msg>> {
        cx.is_target(node)
            .then(|| button(label("inside")).on_press(Msg::Press(7)).into())
    }
}

#[test]
fn a_pop_up_holds_any_widget_but_none_in_it_takes_focus() {
    fn view(_: &Picker) -> Element<'_, Msg> {
        column([
            Element::new(Opener { takes_tab: false }),
            button(label("under")).on_press(Msg::Press(0)).into(),
        ])
        .into()
    }
    let mut ui = picker_ui(&[], None, view, 1.0);
    click(&mut ui, 10, 20);
    let opener = ui.focused();
    assert!(opener.is_some());
    // The button in the pop-up, 80 by 40 below the opener, is clicked like any button.
    assert_eq!(popup(&mut ui), Some(Rect::new(0.0, 40.0, 80.0, 40.0)));
    click(&mut ui, 20, 60);
    assert_eq!(log(&ui), [Msg::Press(7)]);
    assert_eq!(
        ui.focused(),
        opener,
        "a click in the pop-up leaves focus where it was"
    );
    // Keys reach the pop-up as pop-up keys, which a button ignores: Enter does not press it.
    assert!(popup(&mut ui).is_some());
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui), [Msg::Press(7)]);
    // Shift+Tab from the first widget wraps to the last one in the view, not into the pop-up.
    key(&mut ui, Key::Tab, true);
    assert_eq!(popup(&mut ui), None);
    let under = ui.focused();
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui)[1..], [Msg::Press(0)], "{under:?}");
}

#[test]
fn tab_closes_the_menu_even_when_focus_comes_round_to_its_pick_list() {
    fn alone(p: &Picker) -> Element<'_, Msg> {
        pick_list(&p.options, p.selected, Msg::Pick)
            .size(16.0)
            .into()
    }
    let mut ui = picker_ui(&WORDS, None, alone, 1.0);
    click(&mut ui, 10, 20);
    plain(&mut ui, Key::Tab);
    assert_eq!(popup(&mut ui), None);
    assert!(ui.focused().is_some());
}

#[test]
fn a_held_key_neither_reopens_nor_picks() {
    let mut ui = picker_ui(&WORDS, Some("two"), standard, 1.0);
    plain(&mut ui, Key::Tab);
    let held = |ui: &mut UserInterface<Harness<Picker>>, key, repeat| {
        ui.event(window::Event::Key(KeyEvent {
            key,
            scancode: 0,
            pressed: true,
            repeat,
            modifiers: Modifiers::default(),
        }));
    };
    held(&mut ui, Key::Enter, false);
    for _ in 0..3 {
        held(&mut ui, Key::Enter, true);
    }
    assert!(
        popup(&mut ui).is_some(),
        "the press opened it, its repeats did nothing"
    );
    assert!(log(&ui).is_empty());
    // Moving the highlight repeats.
    held(&mut ui, Key::ArrowUp, false);
    held(&mut ui, Key::ArrowDown, true);
    held(&mut ui, Key::ArrowDown, true);
    held(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui), [Msg::Pick("three")]);
    held(&mut ui, Key::Enter, true);
    assert_eq!(popup(&mut ui), None, "a held Enter does not open it again");
}

#[test]
fn a_release_that_no_press_on_the_pick_list_or_menu_began_picks_nothing() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    // The button goes down on empty space and stays down while the keyboard opens the menu.
    move_to(&mut ui, 300, 250);
    button_event(&mut ui, true, 300, 250);
    plain(&mut ui, Key::Tab);
    plain(&mut ui, Key::Space);
    move_to(&mut ui, 20, 104);
    button_event(&mut ui, false, 20, 104);
    assert!(log(&ui).is_empty(), "{:?}", log(&ui));
    assert!(popup(&mut ui).is_some());
    // A click in the menu still picks.
    click(&mut ui, 20, 104);
    assert_eq!(log(&ui), [Msg::Pick("two")]);
}

#[test]
fn a_row_starts_at_the_pixel_it_is_drawn_from() {
    fn padded(p: &Picker) -> Element<'_, Msg> {
        pick_list(&p.options, p.selected, Msg::Pick)
            .size(16.0)
            .padding(Padding::symmetric(8.1, 12.0))
            .into()
    }
    // At 1.25, rows are 40.2 logical pixels tall. The pick list ends at physical 50, so the
    // menu starts at 40 logical and its second row at 44 + 40.2 = 84.2, drawn from physical
    // row 105: logical 84, short of where the row starts unsnapped.
    let mut ui = picker_ui(&WORDS, None, padded, 1.25);
    click(&mut ui, 20, 30);
    click(&mut ui, 30, 105);
    assert_eq!(log(&ui), [Msg::Pick("two")]);
}

#[test]
fn a_menu_with_no_room_to_show_closes() {
    // The pick list fills the window's 40 px: nothing below it or above it.
    let mut ui = sized_ui(&WORDS, None, standard, (400, 40), 1.0);
    click(&mut ui, 10, 20);
    assert_eq!(popup(&mut ui), None);
    plain(&mut ui, Key::ArrowDown);
    plain(&mut ui, Key::Enter);
    assert!(log(&ui).is_empty());
}

#[test]
fn the_menu_stays_below_when_it_fits_there_in_whole_pixels() {
    fn lowered(p: &Picker) -> Element<'_, Msg> {
        column([
            Space::new(10.0, 60.0).into(),
            pick_list(&p.options, p.selected, Msg::Pick)
                .size(16.0)
                .padding(Padding::symmetric(8.1, 12.0))
                .into(),
        ])
        .into()
    }
    // At 1.25 the pick list shows from 60 to 100 logical; a one-row menu is 48.2 tall, and
    // below it are 48 logical pixels, but its bottom snaps to physical 185, the window's edge.
    let mut ui = sized_ui(&["one"], None, lowered, (500, 185), 1.25);
    click(&mut ui, 20, 100);
    assert_eq!(popup(&mut ui).map(|r| r.y), Some(100.0));
}

#[test]
fn closing_the_menu_leaves_nothing_of_it_hovered() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    move_to(&mut ui, 20, 60);
    let under = ui.hovered();
    click(&mut ui, 10, 20);
    move_to(&mut ui, 20, 60);
    // Only the press: its release would lay the view out again.
    ui.event(window::Event::Key(KeyEvent {
        key: Key::Enter,
        scancode: 0,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::default(),
    }));
    assert_eq!(log(&ui), [Msg::Pick("one")]);
    // No layout since the menu closed: the hit list still holds it.
    move_to(&mut ui, 21, 60);
    assert_eq!(ui.hovered(), under);
}

#[test]
fn the_pointer_finds_the_menu_where_the_window_moved_it() {
    fn right(p: &Picker) -> Element<'_, Msg> {
        row([
            horizontal_space().into(),
            pick_list(&p.options, p.selected, Msg::Pick)
                .size(16.0)
                .into(),
        ])
        .width(Length::Fill)
        .into()
    }
    // The pick list is 92 wide at the window's right edge, its menu below it.
    let mut ui = picker_ui(&ITEMS, None, right, 1.0);
    click(&mut ui, 350, 20);
    assert_eq!(popup(&mut ui).map(|r| r.x), Some(308.0));
    // Wider by 200 px, and the wheel over where the menu now is, before any frame.
    ui.event(window::Event::Resized {
        width: 600,
        height: 300,
    });
    wheel(&mut ui, 550, 100, -1.0);
    assert!(popup(&mut ui).is_some(), "the wheel scrolled the menu");
    click(&mut ui, 550, 50);
    assert_eq!(log(&ui), [Msg::Pick("item 01")]);
}

#[test]
fn long_options_stay_off_the_scroll_bar() {
    const LONG: [&str; 12] = ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"; 12];
    let mut ui = picker_ui(&LONG, None, standard, 1.0);
    click(&mut ui, 10, 20);
    // Wider than the window: the menu takes its 400 px, rows the 390 left of the track.
    assert_eq!(popup(&mut ui).map(|r| r.width), Some(400.0));
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 300, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    let at = |x: usize, y: usize| canvas.pixels()[y * 400 + x];
    // Left of the thumb, in the track: the menu's surface beside the first row's text, as in
    // the space above the rows.
    assert_eq!(at(391, 60), at(391, 42));
    assert_ne!(at(380, 60), at(380, 42), "the text runs up to the track");
}

#[test]
fn a_pick_list_of_a_set_width_measures_no_option() {
    fn fixed(p: &Picker) -> Element<'_, Msg> {
        pick_list(&p.options, p.selected, Msg::Pick)
            .size(16.0)
            .width(100.0)
            .into()
    }
    let ui = picker_ui(&WORDS, Some("two"), fixed, 1.0);
    // Only the label it shows.
    assert_eq!(ui.stats().text.shaped, 1);
}

fn enter_down<A: App>(ui: &mut UserInterface<A>) {
    ui.event(window::Event::Key(KeyEvent {
        key: Key::Enter,
        scancode: 0,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::default(),
    }));
}

#[test]
fn a_menu_without_a_row_in_view_closes_and_picks_nothing() {
    // Below the 40 px pick list are 4 px: room for the menu's border, none for a row.
    let mut ui = sized_ui(&WORDS, Some("one"), standard, (400, 44), 1.0);
    plain(&mut ui, Key::Tab);
    plain(&mut ui, Key::Enter);
    assert_eq!(popup(&mut ui), None);
    plain(&mut ui, Key::Enter);
    assert!(log(&ui).is_empty(), "{:?}", log(&ui));
}

#[test]
fn a_release_without_its_press_picks_nothing() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    // The click that opens the menu ends on the pick list, outside the menu.
    click(&mut ui, 10, 20);
    // A release over an option that no press began.
    move_to(&mut ui, 20, 104);
    button_event(&mut ui, false, 20, 104);
    assert!(log(&ui).is_empty(), "{:?}", log(&ui));
    assert!(popup(&mut ui).is_some());
}

#[test]
fn a_menu_turned_down_for_room_leaves_no_state_behind() {
    let mut ui = picker_ui(&WORDS, Some("one"), standard, 1.0);
    plain(&mut ui, Key::Tab);
    plain(&mut ui, Key::Enter);
    plain(&mut ui, Key::ArrowDown);
    // The window shrinks to the pick list: the next layout turns the menu down, and the Enter
    // that triggered it then opens it again.
    ui.event(window::Event::Resized {
        width: 400,
        height: 40,
    });
    enter_down(&mut ui);
    ui.event(window::Event::Resized {
        width: 400,
        height: 300,
    });
    // Opened again, at the selected option.
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui), [Msg::Pick("one")]);
}

#[test]
fn the_pixel_a_row_is_drawn_on_is_the_one_a_click_picks() {
    fn padded(p: &Picker) -> Element<'_, Msg> {
        pick_list(&p.options, p.selected, Msg::Pick)
            .size(16.0)
            .padding(Padding::symmetric(7.4, 12.0))
            .into()
    }
    const FOUR: [&str; 4] = ["one", "two", "three", "four"];
    // At 1.25, rows are 38.8 logical pixels: 48.5 physical. Around the edge between the third
    // row, highlighted, and the fourth, each pixel must be picked as the row it is drawn in.
    for y in 196..=202 {
        let mut ui = picker_ui(&FOUR, Some("three"), padded, 1.25);
        click(&mut ui, 20, 24);
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(500, 375, Theme::DARK.background).expect("canvas");
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
        let at = |y: usize| canvas.pixels()[y * 500 + 85];
        // Right of the text, in the middle of the highlighted third row.
        let highlight = at(175);
        let drawn_third = at(y as usize) == highlight;
        // Pressing on the pixel, without a move first: the highlight stays where it was drawn.
        button_event(&mut ui, true, 85, y);
        button_event(&mut ui, false, 85, y);
        let picked = if drawn_third { "three" } else { "four" };
        assert_eq!(log(&ui), [Msg::Pick(picked)], "pixel row {y}");
    }
}

#[test]
fn grabbing_the_thumb_by_its_first_pixel_scrolls_nothing() {
    // Rows that show under the pointer at y, after grabbing the thumb at its first drawn pixel
    // or not grabbing it at all.
    let pick = |grab: bool| {
        let mut ui = picker_ui(&ITEMS, Some("item 09"), standard, 1.25);
        click(&mut ui, 20, 24);
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(500, 375, Theme::DARK.background).expect("canvas");
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
        // The thumb, 4 px wide in the middle of the 10 px track at the menu's right edge
        // (92 logical wide): physical 108.
        let thumb = Theme::DARK.scrollbar;
        let rgb = |p: u32| ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
        let first = (0..375)
            .find(|&y| {
                rgb(canvas.pixels()[y * 500 + 108])
                    == (u32::from(thumb.r), u32::from(thumb.g), u32::from(thumb.b))
            })
            .expect("a thumb");
        if grab {
            button_event(&mut ui, true, 108, first as i32);
            button_event(&mut ui, false, 108, first as i32);
        }
        move_to(&mut ui, 20, 100);
        plain(&mut ui, Key::Enter);
        log(&ui).to_vec()
    };
    assert_eq!(pick(true), pick(false));
}

#[test]
fn a_short_scroll_bar_still_drags() {
    // Below the 40 px pick list are 24 px: rows get 16, and the thumb half of them.
    let mut ui = sized_ui(&ITEMS, None, standard, (400, 64), 1.0);
    click(&mut ui, 10, 20);
    move_to(&mut ui, 87, 45);
    button_event(&mut ui, true, 87, 45);
    move_to(&mut ui, 87, 200);
    button_event(&mut ui, false, 87, 200);
    // Dragged to the end: the last row shows under the pointer.
    move_to(&mut ui, 20, 50);
    plain(&mut ui, Key::Enter);
    assert_eq!(log(&ui), [Msg::Pick("item 19")]);
}

#[test]
fn picking_an_option_moves_nothing_beside_a_pick_list_with_a_placeholder() {
    fn with_placeholder(p: &Picker) -> Element<'_, Msg> {
        row([
            pick_list(&p.options, p.selected, Msg::Pick)
                .size(16.0)
                .placeholder("Choose a language")
                .into(),
            button(label("go")).on_press(Msg::Press(1)).into(),
        ])
        .into()
    }
    let mut ui = picker_ui(&WORDS, None, with_placeholder, 1.0);
    let beside =
        |ui: &mut UserInterface<Harness<Picker>>| ui.layout_tree().children()[1].bounds().x;
    let before = beside(&mut ui);
    ui.update(Msg::Pick("one"));
    assert_eq!(beside(&mut ui), before);
}

#[test]
fn tab_the_pop_up_leaves_closes_it_even_when_its_widget_takes_tab() {
    fn view(_: &Picker) -> Element<'_, Msg> {
        Element::new(Opener { takes_tab: true })
    }
    let mut ui = picker_ui(&[], None, view, 1.0);
    click(&mut ui, 10, 20);
    assert!(popup(&mut ui).is_some());
    let opener = ui.focused();
    plain(&mut ui, Key::Tab);
    assert_eq!(popup(&mut ui), None);
    assert_eq!(ui.focused(), opener, "the widget took Tab: focus stays");
}

#[test]
fn losing_the_pointer_mid_press_arms_nothing() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    move_to(&mut ui, 10, 20);
    button_event(&mut ui, true, 10, 20);
    move_to(&mut ui, 20, 104);
    ui.event(window::Event::PointerCaptureLost);
    button_event(&mut ui, false, 20, 104);
    assert!(log(&ui).is_empty(), "{:?}", log(&ui));
    assert!(popup(&mut ui).is_some());
}

#[test]
fn a_click_on_the_menus_border_picks_nothing() {
    let mut ui = picker_ui(&WORDS, None, standard, 1.0);
    click(&mut ui, 10, 20);
    // The menu's left edge, beside the first row.
    click(&mut ui, 0, 64);
    click(&mut ui, 2, 64);
    assert!(log(&ui).is_empty(), "{:?}", log(&ui));
    assert!(popup(&mut ui).is_some());
}

#[test]
fn a_menu_without_a_whole_pixel_for_its_rows_closes() {
    // At 115.625%, the pick list ends at physical 46 and the window at 56: the menu's insets
    // take what is below it.
    let mut ui = sized_ui(&WORDS, Some("one"), standard, (462, 56), 1.156_25);
    plain(&mut ui, Key::Tab);
    plain(&mut ui, Key::Enter);
    assert_eq!(popup(&mut ui), None);
    plain(&mut ui, Key::Enter);
    assert!(log(&ui).is_empty(), "{:?}", log(&ui));
}

#[test]
fn scrolled_to_the_end_the_last_row_reaches_the_last_pixel() {
    fn padded(p: &Picker) -> Element<'_, Msg> {
        pick_list(&p.options, p.selected, Msg::Pick)
            .size(16.0)
            .padding(Padding::symmetric(8.093_75, 12.0))
            .into()
    }
    // Rows of 40.1875 px; eight of them, 321.5 px, are shown in 321 whole pixels, from 44.
    let mut ui = sized_ui(&ITEMS[..11], None, padded, (400, 500), 1.0);
    click(&mut ui, 10, 20);
    plain(&mut ui, Key::End);
    click(&mut ui, 20, 44 + 321 - 1);
    assert_eq!(log(&ui), [Msg::Pick("item 10")]);
}

#[test]
fn the_thumb_shows_on_a_one_pixel_track() {
    // Below the 40 px pick list are 9 px: a pixel for the rows, between the insets.
    let mut ui = sized_ui(&ITEMS, None, standard, (400, 49), 1.0);
    click(&mut ui, 10, 20);
    plain(&mut ui, Key::End);
    let mut renderer = Renderer::new();
    let mut canvas = Canvas::new(400, 49, Theme::DARK.background).expect("canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    renderer.render(&mut scene, &mut canvas, Theme::DARK.background);
    let thumb = Theme::DARK.scrollbar;
    let pixel = canvas.pixels()[44 * 400 + 87];
    let rgb = ((pixel >> 16) & 0xff, (pixel >> 8) & 0xff, pixel & 0xff);
    assert_eq!(
        rgb,
        (u32::from(thumb.r), u32::from(thumb.g), u32::from(thumb.b))
    );
}

/// The menu goes with the first click, and what was under it has not been read yet.
#[test]
fn a_double_click_on_an_option_does_not_press_what_is_under_it() {
    let view = |picker: &Picker| {
        let list = pick_list(&WORDS, picker.selected, Msg::Pick);
        let below = button(label("below")).on_press(Msg::Toggle("hide"));
        column([list.into(), below.height(120.0).width(80.0).into()]).into()
    };
    let mut ui = picker_ui(&[], None, view, 1.0);
    let start = std::time::Instant::now();
    ui.set_clock(start);
    click(&mut ui, 20, 20);
    click(&mut ui, 20, 100);
    assert_eq!(ui.app().state.selected, Some("two"));
    click(&mut ui, 20, 100);
    assert!(!ui.app().state.hidden);
    ui.set_clock(start + std::time::Duration::from_secs(1));
    click(&mut ui, 20, 100);
    assert!(ui.app().state.hidden);
}

/// Whether by assistive technology, which reaches what nobody sees, or by a key after the wheel moved
/// the focused pick list away.
#[test]
fn a_menu_opens_at_a_pick_list_that_is_scrolled_out_of_view() {
    fn below(p: &Picker) -> Element<'_, Msg> {
        scrollable(column([
            Space::new(10.0, 1000.0).into(),
            pick_list(&p.options, p.selected, Msg::Pick)
                .label("Numbers")
                .size(16.0)
                .into(),
            Space::new(10.0, 1000.0).into(),
        ]))
        .into()
    }
    let mut ui = picker_ui(&WORDS, None, below, 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let combo = |ui: &mut UserInterface<Harness<Picker>>| {
        ui.draw(&mut Scene::new());
        let tree = ui.take_access_tree().expect("a tree");
        let mut pending = vec![AccessId(0)];
        while let Some(id) = pending.pop() {
            let node = tree.get(id).expect("a node");
            if node.role == Role::ComboBox {
                return (id, node.expanded);
            }
            pending.extend(tree.children(id));
        }
        panic!("no pick list");
    };
    let (id, expanded) = combo(&mut ui);
    assert_eq!(expanded, Some(false));
    let action = AccessEvent::Action(id, AccessAction::Expand);
    ui.event(window::Event::Access(action));
    assert_eq!(combo(&mut ui).1, Some(true));
    assert!(popup(&mut ui).is_some());

    plain(&mut ui, Key::Escape);
    assert_eq!(popup(&mut ui), None);
    wheel(&mut ui, 200, 100, 50.0);
    assert_eq!(combo(&mut ui).1, Some(false));
    plain(&mut ui, Key::Enter);
    assert_eq!(combo(&mut ui).1, Some(true));
    assert!(popup(&mut ui).is_some());
}

#[test]
fn a_finger_scrolls_a_long_menu_and_picks_from_it() {
    let mut ui = picker_ui(&ITEMS, None, standard, 1.0);
    let finger = |ui: &mut UserInterface<Harness<Picker>>, phase, y| {
        let (x, time) = (20, 0);
        ui.event(window::Event::Touch { phase, x, y, time });
    };
    ui.draw(&mut Scene::new());
    finger(&mut ui, window::TouchPhase::Down, 20);
    finger(&mut ui, window::TouchPhase::Up, 20);
    ui.draw(&mut Scene::new());
    // As far as the wheel in the test above.
    finger(&mut ui, window::TouchPhase::Down, 200);
    finger(&mut ui, window::TouchPhase::Moved, 180);
    finger(&mut ui, window::TouchPhase::Moved, 152);
    finger(&mut ui, window::TouchPhase::Up, 152);
    assert!(popup(&mut ui).is_some());
    ui.draw(&mut Scene::new());
    finger(&mut ui, window::TouchPhase::Down, 50);
    finger(&mut ui, window::TouchPhase::Up, 50);
    assert_eq!(log(&ui), [Msg::Pick("item 01")]);
    assert_eq!(popup(&mut ui), None);
}

#[test]
fn a_finger_picks_only_what_it_touched_and_what_does_not_scroll_goes_on_nowhere() {
    let opened = || {
        let mut ui = picker_ui(&ITEMS, None, standard, 1.0);
        ui.be_smooth();
        click(&mut ui, 10, 20);
        ui.draw(&mut Scene::new());
        ui
    };
    let finger = |ui: &mut UserInterface<Harness<Picker>>, phase, y, time| {
        ui.event(window::Event::Touch {
            phase,
            x: 20,
            y,
            time,
        });
    };
    // Another one comes under it with the wheel.
    let mut ui = opened();
    finger(&mut ui, window::TouchPhase::Down, 100, 0);
    wheel(&mut ui, 20, 100, -3.0);
    finger(&mut ui, window::TouchPhase::Up, 100, 50);
    assert_eq!(log(&ui), []);
    // The menu is at its beginning already.
    let mut ui = opened();
    finger(&mut ui, window::TouchPhase::Down, 60, 0);
    finger(&mut ui, window::TouchPhase::Moved, 160, 50);
    finger(&mut ui, window::TouchPhase::Up, 160, 50);
    finger(&mut ui, window::TouchPhase::Down, 60, 100);
    finger(&mut ui, window::TouchPhase::Up, 60, 100);
    assert_eq!(log(&ui), [Msg::Pick("item 00")]);
}
