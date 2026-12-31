//! What there is to choose from for the logo, in the user's language.

use std::fmt;

use duydas_i18n::{Key, Localizer};
use duydas_toolkit::Element;
use duydas_toolkit::widgets::pick_list;

use super::{Look, Movement, Shape, Tint};

/// One of the choices, and its name.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Named<T>(pub(crate) T, pub(crate) String);

impl<T> fmt::Display for Named<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}

#[derive(Debug)]
pub(crate) struct Looks {
    shapes: Vec<Named<Shape>>,
    tints: Vec<Named<Tint>>,
    movements: Vec<Named<Option<Movement>>>,
}

impl Looks {
    pub(crate) fn all(l: &Localizer) -> Self {
        let shape = |it| match it {
            Shape::Fold => Key::LogoShapeFold,
            Shape::Line => Key::LogoShapeLine,
        };
        let tint = |it| match it {
            Tint::Turquoise => Key::LogoColorTurquoise,
            Tint::Amber => Key::LogoColorAmber,
            Tint::Pomegranate => Key::LogoColorPomegranate,
            Tint::Olive => Key::LogoColorOlive,
        };
        let movement = |it| match it {
            None => Key::LogoMovementChanging,
            Some(Movement::Wave) => Key::LogoMovementWave,
            Some(Movement::Curl) => Key::LogoMovementCurl,
            Some(Movement::Drops) => Key::LogoMovementDrops,
        };
        let movements = [None].into_iter().chain(Movement::ALL.map(Some));
        Self {
            shapes: Shape::ALL.map(|it| Named(it, l.tr(shape(it)))).into(),
            tints: Tint::ALL.map(|it| Named(it, l.tr(tint(it)))).into(),
            movements: movements.map(|it| Named(it, l.tr(movement(it)))).collect(),
        }
    }

    /// The three lists, with what each is called.
    pub(crate) fn lists<M: Clone + 'static>(
        &self,
        l: &Localizer,
        look: Look,
        choose: fn(Look) -> M,
    ) -> [(Key, Element<'_, M>); 3] {
        let shape = pick_list(&self.shapes, named(&self.shapes, look.shape), move |it| {
            choose(Look {
                shape: it.0,
                ..look
            })
        });
        let tint = pick_list(&self.tints, named(&self.tints, look.tint), move |it| {
            choose(Look { tint: it.0, ..look })
        });
        let movement = named(&self.movements, look.movement);
        let movement = pick_list(&self.movements, movement, move |it| {
            choose(Look {
                movement: it.0,
                ..look
            })
        });
        let wide = duydas_toolkit::Length::Fill;
        [
            (
                Key::LogoShape,
                shape.label(l.tr(Key::LogoShape)).width(wide).into(),
            ),
            (
                Key::LogoColor,
                tint.label(l.tr(Key::LogoColor)).width(wide).into(),
            ),
            (
                Key::LogoMovement,
                movement.label(l.tr(Key::LogoMovement)).width(wide).into(),
            ),
        ]
    }
}

/// The one that is chosen, as a list wants it.
pub(crate) fn named<T: Copy + PartialEq>(all: &[Named<T>], chosen: T) -> Option<Named<T>> {
    let found = all.iter().find(|it| it.0 == chosen)?;
    Some(Named(chosen, found.1.clone()))
}
