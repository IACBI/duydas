//! What assistive technology sees of the view, and what it asks of it. Text is 16 px of the box
//! font, 24 px a line.

use duydas_render::Scene;
use duydas_sys::access::{Event as AccessEvent, Node as AccessNode, NodeId};
use duydas_sys::window::{self, ImeEvent, Key};

use super::{Harness, Msg, fonts, key, label, log};
use crate::editor::{Action, Content, Position, Selection};
use crate::widgets::{
    ButtonStyle, Jump, button, checkbox, column, container, pick_list, row, scrollable, text,
    text_editor, virtual_list,
};
use crate::*;

const WORDS: [&str; 3] = ["one", "two", "three"];

/// An option as the tree describes it: its name, whether it is chosen, and its place.
type Choice = (String, Option<bool>, Option<(u32, u32)>);

struct Form {
    content: Content,
    words: Vec<&'static str>,
    picked: &'static str,
    rows: Vec<String>,
    reveal: bool,
}

fn apply(form: &mut Form, message: &Msg) {
    match message {
        Msg::Edit(_, action) => form.content.perform(action.clone()),
        Msg::Pick(option) => form.picked = option,
        Msg::Toggle("secret") => form.content = Content::secret(),
        Msg::Toggle("reveal") => form.reveal = true,
        Msg::Toggle("hide") => form.reveal = false,
        Msg::Toggle("more") => form.words.insert(0, "zero"),
        _ => {}
    }
}

fn view(form: &Form) -> Element<'_, Msg> {
    let history = virtual_list(
        &form.rows,
        |row| row.clone(),
        |row| text(row.as_str()).size(16.0).into(),
    )
    .height(100.0)
    .estimate(24.0)
    .browsable(true)
    .label("History");
    column([
        text("Title").size(16.0).heading(1).into(),
        pick_list(&form.words, Some(form.picked), Msg::Pick)
            .label("Language")
            .size(16.0)
            .into(),
        text_editor(&form.content)
            .on_action(|a| Msg::Edit(0, a))
            .placeholder("Message")
            .reveal(form.reveal)
            .size(16.0)
            .into(),
        row([
            button(label("Send")).on_press(Msg::Send).into(),
            button(label("Off")).into(),
        ])
        .into(),
        history.into(),
    ])
    .into()
}

fn form_ui(rows: usize) -> UserInterface<Harness<Form>> {
    let app = Harness {
        state: Form {
            content: Content::with_text("abc"),
            words: WORDS.to_vec(),
            picked: "two",
            reveal: false,
            rows: (0..rows).map(|i| format!("row {i}")).collect(),
        },
        view,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    ui
}

/// The tree after a frame.
fn tree<A: App>(ui: &mut UserInterface<A>) -> AccessTree {
    ui.draw(&mut Scene::new());
    ui.take_access_tree().expect("a tree after each frame")
}

/// The first node, in tree order, with this role and name.
fn find(tree: &AccessTree, role: Role, name: &str) -> AccessId {
    let mut pending = vec![AccessId(0)];
    while let Some(id) = pending.pop() {
        let node = tree.get(id).expect("a node");
        if node.role == role && node.name == name {
            return id;
        }
        pending.extend(tree.children(id).iter().rev());
    }
    panic!("no {role:?} {name:?}");
}

fn node(tree: &AccessTree, role: Role, name: &str) -> AccessNode {
    tree.get(find(tree, role, name)).expect("a node").clone()
}

fn ask<A: App>(ui: &mut UserInterface<A>, id: AccessId, action: AccessAction) {
    ui.event(window::Event::Access(AccessEvent::Action(id, action)));
}

fn text_of(node: &AccessNode) -> (String, usize, usize) {
    let text = node.text.as_ref().expect("text");
    (text.layout.text().to_owned(), text.anchor, text.focus)
}

#[test]
fn nothing_is_described_until_something_asks() {
    let app = Harness {
        state: Form {
            content: Content::new(),
            words: WORDS.to_vec(),
            picked: "one",
            rows: Vec::new(),
            reveal: false,
        },
        view,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.draw(&mut Scene::new());
    assert!(ui.take_access_tree().is_none());
    // Whatever asked has the tree at once, before any frame.
    ui.event(window::Event::Access(AccessEvent::Activated));
    assert!(ui.take_access_tree().is_some());
    assert!(ui.take_access_tree().is_none());
    let tree = tree(&mut ui);
    let frame = tree.get(AccessId(0)).expect("the frame").bounds;
    let covers = (frame.x, frame.y, frame.width, frame.height);
    assert_eq!(covers, (0, 0, 400, 300), "the client area");
}

#[test]
fn the_tree_says_what_each_widget_is_and_where() {
    let mut ui = form_ui(30);
    let tree = tree(&mut ui);
    let top: Vec<Role> = tree
        .children(AccessId(0))
        .iter()
        .map(|&id| tree.get(id).expect("a node").role)
        .collect();
    assert_eq!(
        top,
        [
            Role::Heading(1),
            Role::ComboBox,
            Role::TextInput,
            Role::Button,
            Role::Button,
            Role::List
        ]
    );
    let heading = node(&tree, Role::Heading(1), "Title");
    assert_eq!(
        (heading.bounds.x, heading.bounds.y, heading.bounds.height),
        (0, 0, 24)
    );
    let combo = node(&tree, Role::ComboBox, "Language");
    assert_eq!(
        (combo.value.as_deref(), combo.expanded, combo.focusable),
        (Some("two"), Some(false), true)
    );
    let field = node(&tree, Role::TextInput, "Message");
    assert_eq!(text_of(&field), ("abc".into(), 3, 3));
    // The label names the button and is not told again inside it.
    let send = find(&tree, Role::Button, "Send");
    assert!(tree.children(send).is_empty());
    assert!(!tree.get(send).expect("a button").disabled);
    assert!(node(&tree, Role::Button, "Off").disabled);
    // The history: the rows built, each with its place among all of them, and those scrolled
    // out of view say so.
    let list = find(&tree, Role::List, "History");
    let rows: Vec<AccessNode> = tree
        .children(list)
        .iter()
        .map(|&id| tree.get(id).expect("a row").clone())
        .collect();
    assert!(
        rows.len() < 30,
        "only the rows near the view: {}",
        rows.len()
    );
    assert_eq!(rows[0].name, "row 0");
    assert_eq!(rows[0].position, Some((1, 30)));
    assert!(!rows[0].offscreen);
    assert!(rows.iter().any(|row| row.offscreen));
    assert!(
        rows.iter()
            .all(|row| row.role == Role::ListItem && row.focusable)
    );
    assert_eq!(tree.focus(), None);
}

#[test]
fn a_field_shows_where_its_caret_and_characters_are() {
    let mut ui = form_ui(3);
    let tree = tree(&mut ui);
    let field = node(&tree, Role::TextInput, "Message");
    let layout = &field.text.as_ref().expect("text").layout;
    let a = layout.rects(0..1)[0];
    let c = layout.rects(2..3)[0];
    let caret = layout.caret(3).expect("in view");
    assert_eq!((caret.x, caret.width), (c.x + c.width.cast_signed(), 1));
    assert_eq!(layout.caret(0).expect("in view").x, a.x);
    // The right half of a is still a, though the nearest caret is after it.
    let right = a.x + a.width.cast_signed() - 2;
    assert_eq!(layout.character_at(right, a.y + 2), Some(0..1));
    assert_eq!(layout.offset_at(right, a.y + 2), 1);
    assert_eq!(layout.character_at(c.x + 100, c.y + 2), None);
    let below = field.bounds.y + field.bounds.height.cast_signed() + 5;
    assert_eq!(layout.character_at(a.x + 2, below), None, "not on any line");

    let id = find(&tree, Role::TextInput, "Message");
    ask(&mut ui, id, AccessAction::SetText(String::new()));
    let empty = node(&self::tree(&mut ui), Role::TextInput, "Message");
    let caret = empty.text.as_ref().expect("text").layout.caret(0);
    assert!(
        caret.is_some_and(|bar| bar.height > 0),
        "an empty field still has its caret"
    );
}

#[test]
fn assistive_technology_presses_edits_and_focuses() {
    let mut ui = form_ui(3);
    let tree = tree(&mut ui);
    ask(
        &mut ui,
        find(&tree, Role::Button, "Send"),
        AccessAction::Press,
    );
    assert_eq!(log(&ui), [Msg::Send]);
    // A disabled button does nothing.
    ask(
        &mut ui,
        find(&tree, Role::Button, "Off"),
        AccessAction::Press,
    );
    assert_eq!(log(&ui).len(), 1);

    let field = find(&tree, Role::TextInput, "Message");
    ask(&mut ui, field, AccessAction::Focus);
    assert_eq!(self::tree(&mut ui).focus(), Some(field));
    ask(&mut ui, field, AccessAction::SetText("yeni metin".into()));
    assert_eq!(ui.app().state.content.text(), "yeni metin");
    ask(
        &mut ui,
        field,
        AccessAction::SetSelection {
            anchor: 0,
            focus: 4,
        },
    );
    let selection = Selection::new(Position::new(0), Position::new(4));
    assert_eq!(ui.app().state.content.selection(), selection);
    let now = self::tree(&mut ui);
    assert_eq!(
        text_of(&node(&now, Role::TextInput, "Message")),
        ("yeni metin".into(), 0, 4)
    );

    // While the input method composes, the text shows the composition and nothing replaces it.
    ui.event(window::Event::Ime(ImeEvent::Start));
    ui.event(window::Event::Ime(ImeEvent::Preedit {
        text: "にほ".into(),
        cursor: None,
    }));
    let composing = self::tree(&mut ui);
    let shown = text_of(&node(&composing, Role::TextInput, "Message"));
    assert_eq!(shown, ("にほ metin".into(), 6, 6));
    assert!(
        node(&composing, Role::TextInput, "Message")
            .text
            .is_some_and(|t| t.composing)
    );
    ask(&mut ui, field, AccessAction::SetText("x".into()));
    assert_eq!(ui.app().state.content.text(), "yeni metin");
    ask(
        &mut ui,
        field,
        AccessAction::SetSelection {
            anchor: 1,
            focus: 2,
        },
    );
    assert_eq!(ui.app().state.content.selection(), selection);
    let edits = log(&ui)
        .iter()
        .filter(|m| matches!(m, Msg::Edit(_, Action::Paste(_))))
        .count();
    assert_eq!(edits, 1);
}

#[test]
fn a_combo_box_opens_and_its_options_are_picked() {
    let mut ui = form_ui(3);
    let tree = tree(&mut ui);
    let combo = find(&tree, Role::ComboBox, "Language");
    ask(&mut ui, combo, AccessAction::Expand);
    let open = self::tree(&mut ui);
    assert_eq!(open.get(combo).expect("a combo box").expanded, Some(true));
    let menu = open.children(combo);
    assert_eq!(menu.len(), 1);
    let options: Vec<Choice> = open
        .children(menu[0])
        .iter()
        .map(|&id| {
            let option = open.get(id).expect("an option");
            (option.name.clone(), option.selected, option.position)
        })
        .collect();
    assert_eq!(
        options,
        [
            ("one".into(), Some(false), Some((1, 3))),
            ("two".into(), Some(true), Some((2, 3))),
            ("three".into(), Some(false), Some((3, 3))),
        ]
    );
    // Keys go to the highlighted option, which a screen reader follows.
    let two = find(&open, Role::ListItem, "two");
    assert_eq!(open.focus(), Some(two));
    key(&mut ui, Key::ArrowDown, false);
    let moved = self::tree(&mut ui);
    assert_eq!(moved.focus(), Some(find(&moved, Role::ListItem, "three")));
    // The menu is above what it covers.
    let option = moved.get(find(&moved, Role::ListItem, "one")).expect("one");
    assert_eq!(
        moved.hit(option.bounds.x + 1, option.bounds.y + 1),
        find(&moved, Role::ListItem, "one")
    );

    ask(
        &mut ui,
        find(&moved, Role::ListItem, "one"),
        AccessAction::Select,
    );
    assert_eq!(log(&ui), [Msg::Pick("one")]);
    let closed = self::tree(&mut ui);
    let combo = closed.get(combo).expect("a combo box");
    assert_eq!(
        (combo.expanded, combo.value.as_deref()),
        (Some(false), Some("one"))
    );
    assert!(
        closed
            .children(find(&closed, Role::ComboBox, "Language"))
            .is_empty()
    );
    // Collapse closes it again without picking.
    let id = find(&closed, Role::ComboBox, "Language");
    ask(&mut ui, id, AccessAction::Press);
    ask(&mut ui, id, AccessAction::Collapse);
    assert_eq!(
        self::tree(&mut ui).get(id).expect("combo").expanded,
        Some(false)
    );
    assert_eq!(log(&ui).len(), 1);
}

#[test]
fn the_keys_move_from_row_to_row_in_a_browsable_list() {
    let mut ui = form_ui(30);
    let tree = tree(&mut ui);
    let first = find(&tree, Role::ListItem, "row 0");
    ask(&mut ui, first, AccessAction::Focus);
    assert_eq!(self::tree(&mut ui).focus(), Some(first));
    key(&mut ui, Key::ArrowDown, false);
    let next = self::tree(&mut ui);
    assert_eq!(next.focus(), Some(find(&next, Role::ListItem, "row 1")));
    // The last row, which was not built, comes into view.
    key(&mut ui, Key::End, false);
    let end = self::tree(&mut ui);
    let last = find(&end, Role::ListItem, "row 29");
    assert_eq!(end.focus(), Some(last));
    let row = end.get(last).expect("a row");
    assert_eq!((row.offscreen, row.position), (false, Some((30, 30))));
    key(&mut ui, Key::ArrowUp, false);
    let back = self::tree(&mut ui);
    assert_eq!(back.focus(), Some(find(&back, Role::ListItem, "row 28")));
    // Asked to, a row scrolls into view.
    key(&mut ui, Key::Home, false);
    let top = self::tree(&mut ui);
    let hidden = top
        .children(find(&top, Role::List, "History"))
        .iter()
        .copied()
        .find(|&id| top.get(id).is_some_and(|row| row.offscreen))
        .expect("a row out of view");
    ask(&mut ui, hidden, AccessAction::Reveal);
    assert!(!self::tree(&mut ui).get(hidden).expect("the row").offscreen);
}

#[test]
fn tab_stops_at_a_button_in_a_row_only_from_that_row() {
    const ROWS: [u32; 4] = [0, 1, 2, 3];
    const ROWS_OF: [&str; 4] = ["zero", "one", "two", "three"];
    let view = |_: &()| {
        let rows = virtual_list(
            &ROWS,
            |number| *number,
            |number| {
                let delete = button(label("Delete"))
                    .style(ButtonStyle::Quiet)
                    .label(format!("Delete {number}"))
                    .on_press(Msg::Press(*number))
                    .in_row(true);
                row([label(ROWS_OF[*number as usize]), delete.into()]).into()
            },
        );
        let last = button(label("Last")).on_press(Msg::Press(9));
        column([rows.browsable(true).label("History").into(), last.into()]).into()
    };
    let mut ui = super::ui((), view);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let focused = move |ui: &mut UserInterface<Harness<()>>, pressed: Key, shift: bool| {
        key(ui, pressed, shift);
        let tree = tree(ui);
        let node = tree.focus().and_then(|id| tree.get(id));
        node.map(|node| (node.role, node.name.clone()))
            .expect("the focus")
    };
    let is = |role, name: &str| (role, name.to_owned());
    // No row has the keys yet, so none of the buttons is on the way.
    assert_eq!(focused(&mut ui, Key::Tab, false), is(Role::List, "History"));
    assert_eq!(focused(&mut ui, Key::Tab, false), is(Role::Button, "Last"));
    assert_eq!(focused(&mut ui, Key::Tab, true), is(Role::List, "History"));
    // From a row there is only its own.
    focused(&mut ui, Key::Home, false);
    let row = focused(&mut ui, Key::ArrowDown, false);
    // What it is called does not say that it can be deleted, as all of them can.
    assert_eq!(row, is(Role::ListItem, "one"));
    assert_eq!(
        focused(&mut ui, Key::Tab, false),
        is(Role::Button, "Delete 1")
    );
    assert_eq!(focused(&mut ui, Key::Tab, false), is(Role::Button, "Last"));
    assert_eq!(
        focused(&mut ui, Key::Tab, true),
        is(Role::Button, "Delete 1")
    );
    // One that has the focus otherwise is where Tab goes on.
    let there = self::tree(&mut ui);
    ask(
        &mut ui,
        find(&there, Role::Button, "Delete 2"),
        AccessAction::Focus,
    );
    assert_eq!(focused(&mut ui, Key::Tab, false), is(Role::Button, "Last"));
}

/// Also if the keys did not bring the focus there.
#[test]
fn whoever_is_at_a_button_in_a_row_is_at_the_row() {
    const ROWS: [u32; 3] = [0, 1, 2];
    let view = |_: &()| {
        let rows = virtual_list(
            &ROWS,
            |number| *number,
            |number| {
                let one = |name: &str, says: String| {
                    let one = button(label("x")).label(format!("{name} {number}"));
                    Element::from(one.on_press(Msg::Toggle("x")).in_row(true)).key(says)
                };
                let count = button(text(format!("+{number}")))
                    .in_row(true)
                    .names_row(true);
                let said = text(format!("row {number}"));
                let first = one("First", "first".to_owned());
                row([
                    said.into(),
                    first,
                    one("Second", "second".to_owned()),
                    count.into(),
                ])
                .into()
            },
        );
        rows.browsable(true).label("History").into()
    };
    type GetThere = fn(&mut UserInterface<Harness<()>>, NodeId);
    let asks: [GetThere; 2] = [
        |ui, id| ask(ui, id, AccessAction::Focus),
        |ui, id| {
            let at = self::tree(ui).get(id).expect("a button").bounds;
            super::click(ui, at.x + 3, at.y + 3);
        },
    ];
    for get_there in asks {
        let mut ui = super::ui((), view);
        ui.event(window::Event::Access(AccessEvent::Activated));
        for number in [1, 0, 2] {
            let there = tree(&mut ui);
            get_there(
                &mut ui,
                find(&there, Role::Button, &format!("First {number}")),
            );
            key(&mut ui, Key::Tab, false);
            let there = tree(&mut ui);
            let next = there
                .focus()
                .and_then(|id| there.get(id))
                .expect("the focus");
            assert_eq!(next.name, format!("Second {number}"));
        }
        // Back in the list, the arrow keys go on from that row. What differs from row to row is
        // part of its name.
        key(&mut ui, Key::Tab, true);
        key(&mut ui, Key::Tab, true);
        key(&mut ui, Key::ArrowUp, false);
        let there = tree(&mut ui);
        let row = there
            .focus()
            .and_then(|id| there.get(id))
            .expect("the focus");
        assert_eq!((row.role, row.name.as_str()), (Role::ListItem, "row 1 +1"));
    }
}

/// The app sends the user to a row, and the arrow keys and Tab go on from there.
#[test]
fn the_keys_go_on_from_the_row_that_the_list_went_to() {
    fn view((rows, to): &(Vec<String>, Option<usize>)) -> Element<'_, Msg> {
        let list = virtual_list(rows, String::clone, |name| label(name));
        let list = list.height(100.0).browsable(true).label("History");
        match to.and_then(|to| rows.get(to)) {
            Some(name) => list.jump(1, Jump::to(name)).into(),
            None => list.into(),
        }
    }
    let rows = (0..30).map(|i| format!("row {i}")).collect();
    let go = |state: &mut (Vec<String>, Option<usize>), _: &Msg| state.1 = Some(20);
    let mut ui = super::ui_with((rows, None), view, go, (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let list = find(&tree(&mut ui), Role::List, "History");
    ask(&mut ui, list, AccessAction::Focus);
    key(&mut ui, Key::Home, false);
    ui.update(Msg::Send);
    key(&mut ui, Key::ArrowDown, false);
    let tree = tree(&mut ui);
    assert_eq!(tree.focus(), Some(find(&tree, Role::ListItem, "row 21")));
}

/// The keys bring a row into view with the ring around it, also where a click began.
#[test]
fn the_keys_show_a_whole_row_after_a_click_too() {
    fn view(rows: &[u32; 9]) -> Element<'_, Msg> {
        let row = |_: &u32| crate::widgets::Space::new(100.0, 40.0).into();
        let list = virtual_list(rows, |id| *id, row);
        list.height(100.0).browsable(true).into()
    }
    let rows = std::array::from_fn(|i| i as u32);
    let mut ui = super::ui_with(rows, view, |_, _| {}, (400, 300), 1.0);
    ui.layout_tree();
    super::click(&mut ui, 20, 10);
    ui.layout_tree();
    let start = ui.layout_tree().offset;
    // The first one goes to the first row.
    for _ in 0..3 {
        key(&mut ui, Key::ArrowDown, false);
    }
    // The third row ends at 120, and the ring and a pixel are below it.
    assert_eq!(ui.layout_tree().offset - start, 25.0);
}

/// It would begin again at its top otherwise, whenever the keys came to its end.
#[test]
fn the_keys_stop_at_the_end_of_a_last_row_that_is_taller_than_the_view() {
    fn view(heights: &[f32; 3]) -> Element<'_, Msg> {
        let row = |height: &f32| crate::widgets::Space::new(10.0, *height).into();
        let list = virtual_list(heights, |height| std::ptr::from_ref(height).addr(), row);
        let list = list.height(100.0).browsable(true).label("History");
        list.into()
    }
    for down in [Key::ArrowDown, Key::PageDown] {
        let mut ui = super::ui_with([20.0, 20.0, 350.0], view, |_, _| {}, (400, 300), 1.0);
        ui.event(window::Event::Access(AccessEvent::Activated));
        let list = find(&tree(&mut ui), Role::List, "History");
        ask(&mut ui, list, AccessAction::Focus);
        key(&mut ui, Key::Home, false);
        let start = ui.layout_tree().offset;
        let mut before = start;
        for _ in 0..20 {
            key(&mut ui, down, false);
            let offset = ui.layout_tree().offset;
            assert!(offset >= before, "{down:?}: {offset} after {before}");
            before = offset;
        }
        assert_eq!(before - start, 290.0);
    }
}

/// A list in which rows that were never laid out are thought to be 50 px tall.
struct Pages {
    heights: Vec<f32>,
    browsable: bool,
    from_end: bool,
}

fn pages(state: &Pages) -> Element<'_, Msg> {
    let rows = &state.heights[..];
    let key = |height: &f32| std::ptr::from_ref(height).addr();
    let list = virtual_list(rows, key, |height| {
        crate::widgets::Space::new(100.0, *height).into()
    });
    let list = list
        .estimate(50.0)
        .follow_end(state.from_end)
        .label("Pages");
    if state.browsable {
        list.browsable(true).into()
    } else {
        list.focusable(true).into()
    }
}

/// Where the view of [`pages`] begins, from the top of all rows.
fn pages_offset(ui: &mut UserInterface<Harness<Pages>>) -> f32 {
    let tree = tree(ui);
    let first = tree.children(find(&tree, Role::List, "Pages"))[0];
    let (place, _) = tree.get(first).expect("a row").position.expect("a place");
    let list = ui.layout_tree();
    let heights = &ui.app().state.heights[..place as usize - 1];
    heights.iter().sum::<f32>() + list.offset - list.children()[0].bounds().y
}

/// How tall the rows really are is only known once they are laid out.
#[test]
fn no_page_goes_past_what_nobody_has_seen() {
    let patterns: [&[f32]; 8] = [
        &[400.0],
        &[150.0],
        &[100.0],
        &[20.0],
        &[150.0, 52.0, 52.0],
        &[280.0, 52.0, 52.0, 52.0, 52.0],
        &[700.0, 30.0, 30.0],
        &[299.0, 20.0, 310.0, 90.0],
    ];
    let ways = [
        (true, Key::PageUp),
        (true, Key::PageDown),
        (false, Key::PageUp),
        (false, Key::PageDown),
    ];
    for (pattern, (browsable, page)) in patterns.iter().flat_map(|p| ways.map(|way| (p, way))) {
        let what = format!("{pattern:?}, browsable: {browsable}, {page:?}");
        let heights: Vec<f32> = pattern.iter().copied().cycle().take(60).collect();
        let end = heights.iter().sum::<f32>() - 300.0;
        let from_end = page == Key::PageUp;
        let state = Pages {
            heights,
            browsable,
            from_end,
        };
        let mut ui = super::ui_with(state, pages, |_, _| {}, (400, 300), 1.0);
        ui.event(window::Event::Access(AccessEvent::Activated));
        let (mut before, goal) = if from_end { (end, 0.0) } else { (0.0, end) };
        assert!((pages_offset(&mut ui) - before).abs() < 1.0, "{what}");
        key(&mut ui, Key::Tab, false);
        let mut presses = 0;
        while (before - goal).abs() > 1.0 {
            key(&mut ui, page, false);
            let now = pages_offset(&mut ui);
            let moved = (now - before).abs();
            assert!(moved <= 300.0, "{what}: from {before} to {now}");
            before = now;
            presses += 1;
            assert!(presses < 400, "{what}: ends at {before}, not at {goal}");
        }
    }
}

#[test]
fn the_wheel_goes_as_far_as_it_was_turned() {
    for (heights, from_end, notches) in [
        (vec![400.0; 30], true, 10.0),
        (vec![400.0; 30], false, -10.0),
        (vec![20.0; 90], true, 10.0),
        (vec![20.0; 90], false, -10.0),
    ] {
        let what = format!("{} px, {notches}", heights[0]);
        let state = Pages {
            heights,
            browsable: false,
            from_end,
        };
        let mut ui = super::ui_with(state, pages, |_, _| {}, (400, 300), 1.0);
        ui.event(window::Event::Access(AccessEvent::Activated));
        let before = pages_offset(&mut ui);
        super::wheel(&mut ui, 10, 150, notches);
        let moved = before - pages_offset(&mut ui);
        assert!((moved - 48.0 * notches).abs() < 1.0, "{what}: {moved}");
    }
}

/// The button is gone, but not the place that the user was at.
#[test]
fn the_list_takes_the_focus_of_what_goes_away_in_it() {
    fn view(offered: &[bool; 2]) -> Element<'_, Msg> {
        let list = virtual_list(
            offered,
            |offered| std::ptr::from_ref(offered).addr(),
            |offered| {
                let button = offered.then(|| button(label("Go")).in_row(true).on_press(Msg::Send));
                let button = button.map(Element::from);
                column([label("Said")].into_iter().chain(button)).into()
            },
        );
        let list = list.height(100.0).browsable(true).label("History");
        column([
            button(label("First")).on_press(Msg::Send).into(),
            list.into(),
        ])
        .into()
    }
    let take = |offered: &mut [bool; 2], _: &Msg| offered[1] = false;
    let mut ui = super::ui_with([true; 2], view, take, (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let list = find(&tree(&mut ui), Role::List, "History");
    ask(&mut ui, list, AccessAction::Focus);
    key(&mut ui, Key::End, false);
    let is = |role, name: &str| (role, name.to_owned());
    let focused = |ui: &mut UserInterface<_>| {
        let tree = tree(ui);
        let node = tree.focus().and_then(|id| tree.get(id)).expect("a focus");
        (node.role, node.name.clone())
    };
    key(&mut ui, Key::Tab, false);
    assert_eq!(focused(&mut ui), is(Role::Button, "Go"));
    ui.update(Msg::Send);
    assert_eq!(focused(&mut ui), is(Role::ListItem, "Said"));
}

#[test]
fn whoever_was_at_a_row_that_is_gone_is_near_it() {
    fn view((rows,): &(Vec<String>,)) -> Element<'_, Msg> {
        let list = virtual_list(rows, String::clone, |name| label(name));
        list.height(100.0).browsable(true).label("History").into()
    }
    let rows: Vec<_> = (0..6).map(|i| format!("row {i}")).collect();
    let take = |(rows,): &mut (Vec<String>,), message: &Msg| {
        if let Msg::Pick(gone) = message {
            rows.retain(|row| !gone.contains(row.as_str()));
        }
    };
    let mut ui = super::ui_with((rows,), view, take, (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let list = find(&tree(&mut ui), Role::List, "History");
    ask(&mut ui, list, AccessAction::Focus);
    key(&mut ui, Key::Home, false);
    for _ in 0..2 {
        key(&mut ui, Key::ArrowDown, false);
    }
    let mut at = |gone, expected: Option<&str>| {
        ui.update(Msg::Pick(gone));
        let tree = tree(&mut ui);
        let node = tree.focus().and_then(|id| tree.get(id)).expect("a focus");
        let is_row = node.role == Role::ListItem;
        assert_eq!(is_row.then_some(node.name.as_str()), expected);
    };
    at("row 2, row 3", Some("row 4"));
    at("row 4, row 5", Some("row 1"));
    at("row 0, row 1", None);
}

#[test]
fn an_option_keeps_its_id_when_others_come() {
    let mut ui = form_ui(0);
    let tree = tree(&mut ui);
    ask(
        &mut ui,
        find(&tree, Role::ComboBox, "Language"),
        AccessAction::Expand,
    );
    let three = find(&self::tree(&mut ui), Role::ListItem, "three");
    // An option comes before it while the menu is open.
    ui.update(Msg::Toggle("more"));
    let now = self::tree(&mut ui);
    assert_eq!(find(&now, Role::ListItem, "three"), three);
    let place = now.get(three).expect("three").position;
    assert_eq!(place, Some((4, 4)));
    ask(&mut ui, three, AccessAction::Select);
    assert_eq!(log(&ui).last(), Some(&Msg::Pick("three")));
}

#[test]
fn a_button_can_say_more_than_it_shows() {
    let view = |_: &()| {
        let remove = button(label("Remove")).label("Remove ada");
        row([remove.on_press(Msg::Press(1)).into()]).into()
    };
    let mut ui = super::ui((), view);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let tree = tree(&mut ui);
    let button = find(&tree, Role::Button, "Remove ada");
    assert_eq!(tree.children(button), [], "what it shows is not said too");
    ask(&mut ui, button, AccessAction::Press);
    assert_eq!(log(&ui), [Msg::Press(1)]);
}

/// A list of buttons, which a screen reader can press where they are.
fn buttons(rows: &[u32; 2]) -> Element<'_, Msg> {
    virtual_list(
        rows,
        |&id| id,
        |&id| button(label("press")).on_press(Msg::Press(id)).into(),
    )
    .estimate(40.0)
    .browsable(true)
    .label("Buttons")
    .into()
}

#[test]
fn a_row_keeps_what_it_is_inside_its_item() {
    let app = Harness {
        state: [7, 8],
        view: buttons,
        update: |_, _| {},
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let tree = tree(&mut ui);
    let list = find(&tree, Role::List, "Buttons");
    let items = tree.children(list).to_vec();
    assert_eq!(items.len(), 2);
    let inside = tree.children(items[1]);
    assert_eq!(inside.len(), 1, "the button, inside its item");
    let button = tree.get(inside[0]).expect("a button");
    assert_eq!((button.role, button.name.as_str()), (Role::Button, "press"));
    ask(&mut ui, inside[0], AccessAction::Press);
    assert_eq!(log(&ui), [Msg::Press(8)]);
    // Focus on the button goes to the button, which Space then presses.
    ask(&mut ui, inside[0], AccessAction::Focus);
    assert_eq!(self::tree(&mut ui).focus(), Some(inside[0]));
    key(&mut ui, Key::Space, false);
    assert_eq!(log(&ui), [Msg::Press(8), Msg::Press(8)]);
    // The item stands for its row: focus goes there, and the keys go on from it.
    ask(&mut ui, items[0], AccessAction::Focus);
    assert_eq!(self::tree(&mut ui).focus(), Some(items[0]));
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(self::tree(&mut ui).focus(), Some(items[1]));
}

fn far_list(rows: &[u32; 2]) -> Element<'_, Msg> {
    let list = virtual_list(rows, |&id| id, |_| text("row").size(16.0).into())
        .height(100.0)
        .estimate(24.0)
        .browsable(true)
        .label("Far");
    let gap = container(text("gap").size(16.0)).height(400.0);
    scrollable(column([gap.into(), list.into()])).into()
}

/// A field past the window's right edge, and one below its bottom.
fn far_field(content: &Content) -> Element<'_, Msg> {
    let wide = container(text("gap").size(16.0)).width(500.0);
    let right = text_editor(content).placeholder("Right").size(16.0);
    let tall = container(text("gap").size(16.0)).height(400.0);
    let below = text_editor(content).placeholder("Below").size(16.0);
    let side = row([wide.into(), right.into()]);
    scrollable(column([side.into(), tall.into(), below.into()])).into()
}

#[test]
fn a_field_out_of_view_has_no_caret_or_character_on_screen() {
    let app = Harness {
        state: Content::new(),
        view: far_field,
        update: |_, _| {},
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let tree = tree(&mut ui);
    for name in ["Right", "Below"] {
        let field = node(&tree, Role::TextInput, name);
        assert!(field.offscreen, "{name}");
        let layout = &field.text.as_ref().expect("text").layout;
        assert_eq!(layout.caret(0), None, "{name}");
        let (x, y) = (field.bounds.x + 2, field.bounds.y + 2);
        assert_eq!(layout.character_at(x, y), None, "{name}");
    }
}

#[test]
fn an_item_focused_out_of_view_comes_into_it() {
    let app = Harness {
        state: [1, 2],
        view: far_list,
        update: |_, _| {},
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let tree = tree(&mut ui);
    let items = tree.children(find(&tree, Role::List, "Far")).to_vec();
    assert!(tree.get(items[1]).expect("an item").offscreen);
    // What scrolls around the list brings the row into view, as the list itself would.
    ask(&mut ui, items[1], AccessAction::Focus);
    let tree = self::tree(&mut ui);
    assert_eq!(tree.focus(), Some(items[1]));
    let item = tree.get(items[1]).expect("the item");
    assert!(!item.offscreen, "{item:?}");
}

fn reaching(rows: &[u32]) -> Element<'_, Msg> {
    virtual_list(rows, |&id| id, |_| text("row").size(16.0).into())
        .height(100.0)
        .estimate(24.0)
        .browsable(true)
        .label("Pages")
        .on_reach_start(Msg::Toggle("start"))
        .on_reach_end(Msg::Toggle("end"))
        .into()
}

#[test]
fn the_keys_reaching_an_end_tell_the_app() {
    let app = Harness {
        state: (0..30).collect::<Vec<u32>>(),
        view: |rows| reaching(rows),
        update: |_, _| {},
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let tree = tree(&mut ui);
    let first = tree.children(find(&tree, Role::List, "Pages"))[0];
    ask(&mut ui, first, AccessAction::Focus);
    key(&mut ui, Key::End, false);
    super::frame(&mut ui);
    assert_eq!(log(&ui), [Msg::Toggle("end")]);
    key(&mut ui, Key::Home, false);
    super::frame(&mut ui);
    assert_eq!(log(&ui), [Msg::Toggle("end"), Msg::Toggle("start")]);
}

/// The next row is the last one, and a page on from the first one is where it begins.
#[test]
fn a_page_to_the_last_row_tells_the_app() {
    fn view(rows: &[u32; 2]) -> Element<'_, Msg> {
        let row = |_: &u32| crate::widgets::Space::new(10.0, 300.0).into();
        let list = virtual_list(rows, |id| *id, row).estimate(300.0);
        let list = list.on_reach_start(Msg::Toggle("start"));
        list.on_reach_end(Msg::Toggle("end")).browsable(true).into()
    }
    let mut ui = super::ui([1, 2], view);
    key(&mut ui, Key::Tab, false);
    key(&mut ui, Key::Home, false);
    super::frame(&mut ui);
    let before = log(&ui).len();
    for (page, end) in [(Key::PageDown, "end"), (Key::PageUp, "start")] {
        key(&mut ui, page, false);
        super::frame(&mut ui);
        assert_eq!(log(&ui).last(), Some(&Msg::Toggle(end)), "{page:?}");
    }
    assert_eq!(log(&ui).len(), before + 2);
}

/// The app hears by where the view goes, and only once until it has left the end.
#[test]
fn a_page_tells_the_app_by_where_the_view_goes() {
    fn view(state: &Pages) -> Element<'_, Msg> {
        let key = |height: &f32| std::ptr::from_ref(height).addr();
        let row = |height: &f32| crate::widgets::Space::new(10.0, *height).into();
        let list = virtual_list(&state.heights, key, row).on_reach_start(Msg::Toggle("start"));
        let list = list.on_reach_end(Msg::Toggle("end"));
        list.browsable(state.browsable).into()
    }
    let up = (Key::PageUp, None);
    for (heights, keys) in [
        // On the way up, the end of the first row is seen first, and the end is still near.
        (
            vec![900.0, 300.0],
            vec![(Key::End, Some("end")), up, (Key::PageDown, None)],
        ),
        // The third row is in view before the page ends.
        (
            vec![240.0, 30.0, 120.0, 310.0],
            vec![
                (Key::Home, Some("start")),
                (Key::ArrowDown, None),
                (Key::PageDown, Some("end")),
            ],
        ),
        // With the ring around the row, less than a view is left.
        (
            vec![180.0, 30.0, 260.0, 300.0],
            vec![
                (Key::Home, Some("start")),
                (Key::ArrowDown, None),
                (Key::PageDown, Some("end")),
            ],
        ),
        (
            vec![300.0, 260.0, 30.0, 180.0],
            vec![
                (Key::End, Some("end")),
                (Key::ArrowUp, None),
                (Key::PageUp, Some("start")),
            ],
        ),
        // Nobody has laid out the last rows yet, which are lower than they are thought to be.
        (
            [vec![100.0; 6], vec![10.0; 10]].concat(),
            vec![
                (Key::Home, Some("start")),
                (Key::PageDown, None),
                (Key::PageDown, Some("end")),
            ],
        ),
    ] {
        let state = Pages {
            heights,
            browsable: true,
            from_end: false,
        };
        let mut ui = super::ui(state, view);
        key(&mut ui, Key::Tab, false);
        for (press, told) in keys {
            let before = log(&ui).len();
            key(&mut ui, press, false);
            super::frame(&mut ui);
            let told: Vec<_> = told.into_iter().map(Msg::Toggle).collect();
            assert_eq!(log(&ui)[before..], told, "{press:?}");
        }
    }
}

/// The list takes only what it can use.
#[test]
fn what_the_wheel_has_left_scrolls_what_is_around_the_list() {
    fn view(rows: &[u32; 7]) -> Element<'_, Msg> {
        let row = |_: &u32| crate::widgets::Space::new(10.0, 100.0).into();
        let list = virtual_list(rows, |id| *id, row).estimate(100.0);
        let below = crate::widgets::Space::new(10.0, 500.0);
        scrollable(column([list.height(300.0).into(), below.into()])).into()
    }
    let mut ui = super::ui(std::array::from_fn(|i| i as u32), view);
    super::wheel(&mut ui, 10, 150, -10.0);
    assert_eq!(ui.layout_tree().offset, 80.0);
}

#[test]
fn announcements_wait_for_the_window() {
    let mut ui = form_ui(0);
    ui.update(Msg::Toggle("announce"));
    assert_eq!(ui.take_announcements(), ["hello"]);
    assert!(ui.take_announcements().is_empty());
}

#[test]
fn a_secret_is_told_as_dots_and_as_a_secret() {
    let mut ui = form_ui(3);
    let field = find(&tree(&mut ui), Role::TextInput, "Message");
    assert!(!node(&tree(&mut ui), Role::TextInput, "Message").protected);
    // The app's own message, so that the content is one for a secret from here on.
    ui.update(Msg::Toggle("secret"));
    ask(&mut ui, field, AccessAction::SetText("üç söz\n".into()));
    assert_eq!(ui.app().state.content.text(), "üç söz");
    let now = node(&tree(&mut ui), Role::TextInput, "Message");
    assert!(now.protected);
    assert_eq!(text_of(&now), ("••••••".into(), 18, 18));
    ask(
        &mut ui,
        field,
        AccessAction::SetSelection {
            anchor: 3,
            focus: 6,
        },
    );
    assert_eq!(ui.app().state.content.selected_text(), "ç");
    let now = node(&tree(&mut ui), Role::TextInput, "Message");
    assert_eq!(text_of(&now), ("••••••".into(), 3, 6));
    // Who has it shown wants to hear it as well. The caret stays in view.
    ask(&mut ui, field, AccessAction::SetText("ü".repeat(100)));
    for reveal in ["reveal", "hide", "reveal"] {
        ui.update(Msg::Toggle(reveal));
        let now = node(&tree(&mut ui), Role::TextInput, "Message");
        assert_eq!(now.protected, reveal == "hide");
        let (text, _, focus) = text_of(&now);
        assert_eq!(text.contains('ü'), reveal == "reveal");
        let layout = &now.text.as_ref().expect("text").layout;
        assert!(layout.caret(focus).is_some(), "{reveal}");
    }
}

#[test]
fn a_secret_in_place_of_a_field_that_composes_takes_keys() {
    let mut ui = form_ui(3);
    let field = find(&tree(&mut ui), Role::TextInput, "Message");
    ask(&mut ui, field, AccessAction::Focus);
    ui.event(window::Event::Ime(ImeEvent::Start));
    ui.update(Msg::Toggle("secret"));
    tree(&mut ui);
    ui.event(window::Event::Char('a'));
    assert_eq!(ui.app().state.content.text(), "a");
}

#[test]
fn a_check_box_says_whether_it_is_on_and_turns_with_a_click_a_key_and_when_asked() {
    fn toggled(on: &mut bool, message: &Msg) {
        if let Msg::Toggle("write") = message {
            *on = !*on;
        }
    }
    let app = Harness {
        state: false,
        view: |&on: &bool| {
            column([
                checkbox("May write", on)
                    .on_toggle_maybe(Some(Msg::Toggle("write")))
                    .into(),
                checkbox("Reads", true).into(),
            ])
            .into()
        },
        update: toggled,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.event(window::Event::Access(AccessEvent::Activated));
    let is_on = |ui: &mut UserInterface<Harness<bool>>| {
        let node = node(&tree(ui), Role::CheckBox, "May write");
        assert!(node.focusable && !node.disabled);
        node.checked
    };
    assert_eq!(is_on(&mut ui), Some(false));
    let id = find(&tree(&mut ui), Role::CheckBox, "May write");
    ask(&mut ui, id, AccessAction::Press);
    assert_eq!(is_on(&mut ui), Some(true));
    // On the box, and on its label.
    for x in [12, 60] {
        let before = is_on(&mut ui);
        super::click(&mut ui, x, 15);
        assert_eq!(is_on(&mut ui), before.map(|on| !on), "at {x}");
    }
    key(&mut ui, Key::Space, false);
    assert_eq!(is_on(&mut ui), Some(false));

    // So does a button that is on or off.
    let app = Harness {
        state: false,
        view: |&on: &bool| {
            let turn = button(super::label("Write")).checked(on).label("May write");
            turn.on_press(Msg::Toggle("write")).into()
        },
        update: toggled,
        log: Vec::new(),
    };
    let mut other = UserInterface::new(app, fonts(), (400, 300), 1.0);
    other.event(window::Event::Access(AccessEvent::Activated));
    assert_eq!(is_on(&mut other), Some(false));
    let id = find(&tree(&mut other), Role::CheckBox, "May write");
    ask(&mut other, id, AccessAction::Press);
    assert_eq!(is_on(&mut other), Some(true));

    // One that cannot be turned says so, and does not react.
    let fixed = node(&tree(&mut ui), Role::CheckBox, "Reads");
    assert!(fixed.disabled && !fixed.focusable);
    assert_eq!(fixed.checked, Some(true));
    let turns = log(&ui).len();
    super::click(&mut ui, 12, 60);
    assert_eq!(log(&ui).len(), turns);
}
