//! The icons. All are drawn on a square of 24, as solid shapes with details cut out of them, like the
//! logo.

use duydas_i18n::{Key, Localizer};
use duydas_toolkit::widgets::{Button, ButtonStyle, Icon, button, icon as drawn, row, text};
use duydas_toolkit::{Alignment, Drawing, Element, Length, Part};
use duydas_ui::tokens::space;

use Part::{CutFill, CutLine, Fill, Line};

/// The side of an icon beside text, and of one alone.
const BESIDE_TEXT: f32 = 18.0;
const ALONE: f32 = 20.0;

/// An icon beside text of the usual size.
pub(crate) fn beside(icon: &'static Drawing) -> Icon {
    drawn(icon, BESIDE_TEXT)
}

/// A button that has only an icon. What it does is shown beside it when someone turns to it.
pub(crate) fn alone<'a, M: Clone + 'a>(icon: &'static Drawing, says: String) -> Button<'a, M> {
    button(drawn(icon, ALONE)).tip(says)
}

/// The button beside a password that shows it, or hides it again.
pub(crate) fn reveal<'a, M: Clone + 'a>(
    l: &Localizer,
    is_revealed: bool,
    press: M,
) -> Button<'a, M> {
    let (icon, says) = if is_revealed {
        (&HIDE, Key::PasswordHide)
    } else {
        (&SHOW, Key::PasswordShow)
    };
    alone(icon, l.tr(says))
        .style(ButtonStyle::Row)
        .on_press(press)
        .padding(space::MD)
}

/// An icon and what it stands for, as the content of a button.
pub(crate) fn with_text<'a, M: Clone + 'a>(
    icon: &'static Drawing,
    says: String,
    width: Length,
) -> Element<'a, M> {
    let says = text(says).width(width);
    let line = row([beside(icon).into(), says.into()]).spacing(space::SM);
    line.align_items(Alignment::Center).width(width).into()
}

const fn icon(parts: &'static [Part]) -> Drawing {
    Drawing { side: 24.0, parts }
}

/// Answers a message.
pub(crate) static REPLY: Drawing = icon(&[
    Fill("M10.4 4.2V8H12.6A8 8 0 0 1 20.8 16V19.6C19 16.4 16.4 14.4 12.6 14.4H10.4V18.2L2.8 11.2Z"),
    Line(
        "M10.4 4.2V8H12.6A8 8 0 0 1 20.8 16V19.6C19 16.4 16.4 14.4 12.6 14.4H10.4V18.2L2.8 11.2Z",
        0.9,
    ),
]);

/// Reacts to a message.
pub(crate) static REACT: Drawing = icon(&[
    Fill("M2.4 12.6A9 9 0 1 0 20.4 12.6A9 9 0 1 0 2.4 12.6Z"),
    CutFill("M14.4 5A4.6 4.6 0 1 0 23.6 5A4.6 4.6 0 1 0 14.4 5Z"),
    CutLine(
        "M7.6 14.4A4.4 4.4 0 0 0 15.2 14.4M8.6 9.7V10.4M14.2 9.7V10.4",
        2.0,
    ),
    Line("M19 2.2V7.8M16.2 5H21.8", 2.3),
]);

/// Deletes something.
pub(crate) static DELETE: Drawing = icon(&[
    Fill("M5.8 7.2L6.8 19A1.7 1.7 0 0 0 8.5 20.6H15.5A1.7 1.7 0 0 0 17.2 19L18.2 7.2Z"),
    CutLine("M10 11.4V16.6M14 11.4V16.6", 1.8),
    CutLine("M3 7.6H21", 1.4),
    Line("M4.2 5.7H19.8M10 3.6H14", 2.3),
]);

/// Adds a file.
pub(crate) static ATTACH: Drawing = icon(&[Line(
    "M19.8 11.2L12 19A4.7 4.7 0 0 1 5.4 12.4L13.4 4.4A3.2 3.2 0 0 1 17.9 8.9L10.2 16.6A1.6 1.6 0 0 1 7.9 14.3L14.8 7.4",
    2.7,
)]);

/// Sends what is written.
pub(crate) static SEND: Drawing = icon(&[
    Fill("M3 3.4L22 12L3 20.6L5 12Z"),
    Line("M3.4 4L21.4 12L3.4 20L5.2 12Z", 1.0),
    CutLine("M5 12H13", 1.9),
]);

/// The microphone is on.
pub(crate) static MICROPHONE: Drawing = icon(&[
    Fill("M8.8 6.2A3.2 3.2 0 0 1 15.2 6.2V11A3.2 3.2 0 0 1 8.8 11Z"),
    Line(
        "M8.8 6.2A3.2 3.2 0 0 1 15.2 6.2V11A3.2 3.2 0 0 1 8.8 11Z",
        1.6,
    ),
    CutLine("M12.4 7.2H16.4M12.4 10.2H16.4", 1.3),
    Line("M4.8 11.6A7.2 7.2 0 0 0 19.2 11.6M12 18.8V21.2", 2.3),
]);

/// The microphone is off.
pub(crate) static MICROPHONE_OFF: Drawing = icon(&[
    Fill("M8.8 6.2A3.2 3.2 0 0 1 15.2 6.2V11A3.2 3.2 0 0 1 8.8 11Z"),
    Line(
        "M8.8 6.2A3.2 3.2 0 0 1 15.2 6.2V11A3.2 3.2 0 0 1 8.8 11Z",
        1.6,
    ),
    Line("M4.8 11.6A7.2 7.2 0 0 0 19.2 11.6M12 18.8V21.2", 2.3),
    CutLine("M4 3.4L20 20.6", 5.6),
    Line("M4 3.4L20 20.6", 2.4),
]);

/// Leaves a call.
pub(crate) static LEAVE_CALL: Drawing = icon(&[
    Fill(
        "M3 14.2C3 7.6 21 7.6 21 14.2V15.9A1.4 1.4 0 0 1 19.3 17.3L16.4 16.7A1.4 1.4 0 0 1 15.3 15.3V13.4A10 10 0 0 0 8.7 13.4V15.3A1.4 1.4 0 0 1 7.6 16.7L4.7 17.3A1.4 1.4 0 0 1 3 15.9Z",
    ),
    Line(
        "M3 14.2C3 7.6 21 7.6 21 14.2V15.9A1.4 1.4 0 0 1 19.3 17.3L16.4 16.7A1.4 1.4 0 0 1 15.3 15.3V13.4A10 10 0 0 0 8.7 13.4V15.3A1.4 1.4 0 0 1 7.6 16.7L4.7 17.3A1.4 1.4 0 0 1 3 15.9Z",
        1.0,
    ),
]);

/// Joins a call.
pub(crate) static JOIN_CALL: Drawing = icon(&[
    Fill(
        "M19.21 17.52C14.55 22.18 1.82 9.45 6.48 4.79L7.69 3.59A1.4 1.4 0 0 1 9.88 3.8L11.51 6.27A1.4 1.4 0 0 1 11.29 8.04L9.95 9.38A10 10 0 0 0 14.62 14.05L15.96 12.71A1.4 1.4 0 0 1 17.73 12.49L20.2 14.12A1.4 1.4 0 0 1 20.41 16.31Z",
    ),
    Line(
        "M19.21 17.52C14.55 22.18 1.82 9.45 6.48 4.79L7.69 3.59A1.4 1.4 0 0 1 9.88 3.8L11.51 6.27A1.4 1.4 0 0 1 11.29 8.04L9.95 9.38A10 10 0 0 0 14.62 14.05L15.96 12.71A1.4 1.4 0 0 1 17.73 12.49L20.2 14.12A1.4 1.4 0 0 1 20.41 16.31Z",
        1.0,
    ),
    Line("M14.2 3.4A6.6 6.6 0 0 1 20.6 9.8", 2.3),
]);

/// Shows what is hidden, such as a password.
pub(crate) static SHOW: Drawing = icon(&[
    Fill(
        "M2.3 12C4.6 7.8 8 5.6 12 5.6C16 5.6 19.4 7.8 21.7 12C19.4 16.2 16 18.4 12 18.4C8 18.4 4.6 16.2 2.3 12Z",
    ),
    Line(
        "M2.3 12C4.6 7.8 8 5.6 12 5.6C16 5.6 19.4 7.8 21.7 12C19.4 16.2 16 18.4 12 18.4C8 18.4 4.6 16.2 2.3 12Z",
        1.2,
    ),
    CutFill("M8.8 12A3.2 3.2 0 1 0 15.2 12A3.2 3.2 0 1 0 8.8 12Z"),
    CutLine("M8.8 12A3.2 3.2 0 1 0 15.2 12A3.2 3.2 0 1 0 8.8 12Z", 1.8),
]);

/// Hides it again.
pub(crate) static HIDE: Drawing = icon(&[
    Fill(
        "M2.3 12C4.6 7.8 8 5.6 12 5.6C16 5.6 19.4 7.8 21.7 12C19.4 16.2 16 18.4 12 18.4C8 18.4 4.6 16.2 2.3 12Z",
    ),
    Line(
        "M2.3 12C4.6 7.8 8 5.6 12 5.6C16 5.6 19.4 7.8 21.7 12C19.4 16.2 16 18.4 12 18.4C8 18.4 4.6 16.2 2.3 12Z",
        1.2,
    ),
    CutFill("M8.8 12A3.2 3.2 0 1 0 15.2 12A3.2 3.2 0 1 0 8.8 12Z"),
    CutLine("M8.8 12A3.2 3.2 0 1 0 15.2 12A3.2 3.2 0 1 0 8.8 12Z", 1.8),
    CutLine("M4.4 3.6L19.6 20.4", 5.6),
    Line("M4.4 3.6L19.6 20.4", 2.4),
]);

/// Closes something.
pub(crate) static CLOSE: Drawing = icon(&[Line("M6 6L18 18M18 6L6 18", 2.9)]);

/// The settings.
pub(crate) static SETTINGS: Drawing = icon(&[
    Fill(
        "M18.79 10.31L21.48 10.5L21.48 13.5L18.79 13.69L18 15.61L19.77 17.64L17.64 19.77L15.61 18L13.69 18.79L13.5 21.48L10.5 21.48L10.31 18.79L8.39 18L6.36 19.77L4.23 17.64L6 15.61L5.21 13.69L2.52 13.5L2.52 10.5L5.21 10.31L6 8.39L4.23 6.36L6.36 4.23L8.39 6L10.31 5.21L10.5 2.52L13.5 2.52L13.69 5.21L15.61 6L17.64 4.23L19.77 6.36L18 8.39Z",
    ),
    Line(
        "M18.79 10.31L21.48 10.5L21.48 13.5L18.79 13.69L18 15.61L19.77 17.64L17.64 19.77L15.61 18L13.69 18.79L13.5 21.48L10.5 21.48L10.31 18.79L8.39 18L6.36 19.77L4.23 17.64L6 15.61L5.21 13.69L2.52 13.5L2.52 10.5L5.21 10.31L6 8.39L4.23 6.36L6.36 4.23L8.39 6L10.31 5.21L10.5 2.52L13.5 2.52L13.69 5.21L15.61 6L17.64 4.23L19.77 6.36L18 8.39Z",
        1.8,
    ),
    CutFill("M9 12A3 3 0 1 0 15 12A3 3 0 1 0 9 12Z"),
    CutLine("M9 12A3 3 0 1 0 15 12A3 3 0 1 0 9 12Z", 1.9),
]);

/// Looks for messages.
pub(crate) static SEARCH: Drawing = icon(&[
    Fill("M2.4 10.4A8 8 0 1 0 18.4 10.4A8 8 0 1 0 2.4 10.4Z"),
    CutLine("M6.4 10.4A4 4 0 0 1 10.4 6.4", 1.9),
    Line("M17 17L20.6 20.6", 3.2),
]);

/// Makes a channel.
pub(crate) static NEW_CHANNEL: Drawing = icon(&[
    Line("M8.4 4L6.6 18.6M15.2 4L14.6 9M3.8 8.6H18.6M3 14H11", 2.7),
    Line("M18 13.4V21M14.2 17.2H21.8", 2.7),
]);

/// The invites.
pub(crate) static INVITES: Drawing = icon(&[
    Fill(
        "M3.2 7.4A2 2 0 0 1 5.2 5.4H18.8A2 2 0 0 1 20.8 7.4V16.6A2 2 0 0 1 18.8 18.6H5.2A2 2 0 0 1 3.2 16.6Z",
    ),
    Line(
        "M3.2 7.4A2 2 0 0 1 5.2 5.4H18.8A2 2 0 0 1 20.8 7.4V16.6A2 2 0 0 1 18.8 18.6H5.2A2 2 0 0 1 3.2 16.6Z",
        1.0,
    ),
    CutLine("M2.8 7.6L12 13.8L21.2 7.6", 1.9),
]);

/// The roles.
pub(crate) static ROLES: Drawing = icon(&[
    Fill("M12 2.8L19.6 5.6V11.2C19.6 15.9 16.6 19.4 12 21.2C7.4 19.4 4.4 15.9 4.4 11.2V5.6Z"),
    Line(
        "M12 2.8L19.6 5.6V11.2C19.6 15.9 16.6 19.4 12 21.2C7.4 19.4 4.4 15.9 4.4 11.2V5.6Z",
        1.0,
    ),
    CutLine("M8.4 12L11 14.6L15.6 9.6", 2.1),
]);

/// Who is banned.
pub(crate) static BANS: Drawing = icon(&[
    Fill("M2.6 12A9.4 9.4 0 1 0 21.4 12A9.4 9.4 0 1 0 2.6 12Z"),
    CutLine("M7.6 7.6L16.4 16.4", 2.5),
]);

/// The record of what was done.
pub(crate) static RECORD: Drawing = icon(&[
    Fill("M5 5A2 2 0 0 1 7 3H17A2 2 0 0 1 19 5V21L15.7 18.8L12 21L8.3 18.8L5 21Z"),
    CutLine("M8.8 8H15.2M8.8 12.4H13", 1.9),
]);

/// Who is in a call.
pub(crate) static PEOPLE: Drawing = icon(&[
    Fill("M12.6 8.4A3.6 3.6 0 1 0 19.8 8.4A3.6 3.6 0 1 0 12.6 8.4Z"),
    Fill("M9 20.4A7 7 0 0 1 22.6 20.4Z"),
    CutFill("M4.8 8A4 4 0 1 0 12.8 8A4 4 0 1 0 4.8 8Z"),
    CutLine("M4.8 8A4 4 0 1 0 12.8 8A4 4 0 1 0 4.8 8Z", 3.0),
    CutFill("M1.6 20.4A7.2 7.2 0 0 1 16 20.4Z"),
    CutLine("M1.6 20.4A7.2 7.2 0 0 1 16 20.4Z", 3.0),
    Fill("M4.8 8A4 4 0 1 0 12.8 8A4 4 0 1 0 4.8 8Z"),
    Fill("M1.6 20.4A7.2 7.2 0 0 1 16 20.4Z"),
]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_can_be_drawn_and_is_whole() {
        let all = [
            &REPLY,
            &REACT,
            &DELETE,
            &ATTACH,
            &SEND,
            &MICROPHONE,
            &MICROPHONE_OFF,
            &LEAVE_CALL,
            &JOIN_CALL,
            &SHOW,
            &HIDE,
            &CLOSE,
            &SETTINGS,
            &SEARCH,
            &NEW_CHANNEL,
            &INVITES,
            &ROLES,
            &BANS,
            &RECORD,
            &PEOPLE,
        ];
        for (i, icon) in all.into_iter().enumerate() {
            let pixels = icon.pixels(96).expect("paths");
            let ink = pixels.iter().filter(|&&it| it > 127).count();
            assert!((800..6000).contains(&ink), "{i}: {ink}");
            // Nothing is cut off at an edge.
            let is_edge = |at: usize| [at / 96, at % 96].iter().any(|it| [0, 95].contains(it));
            let edge = pixels.iter().enumerate().filter(|it| is_edge(it.0));
            assert_eq!(edge.map(|it| *it.1).max(), Some(0), "{i}");
        }
    }
}
