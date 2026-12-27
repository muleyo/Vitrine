use std::time::{Duration, Instant};

use gpui::{Div, div, ease_out_quint, prelude::*};

const OPENING: Duration = Duration::from_millis(220);
const CLOSING: Duration = Duration::from_millis(200);

/// Something that opens and closes smoothly. Its content stays until it is out of sight.
pub(super) struct Fading<T> {
    content: Option<T>,
    open: bool,
    from: f32,
    changed: Option<Instant>,
}

impl<T> Default for Fading<T> {
    fn default() -> Self {
        Self { content: None, open: false, from: 0., changed: None }
    }
}

impl<T> Fading<T> {
    pub(super) fn open(&mut self, content: T) {
        *self = Self { content: Some(content), open: true, from: 0., changed: Some(Instant::now()) };
    }

    pub(super) fn close(&mut self) {
        if self.open {
            (self.from, self.open, self.changed) = (self.shown(), false, Some(Instant::now()));
        }
    }

    /// `None` as soon as it starts to close.
    pub(super) fn get(&self) -> Option<&T> {
        self.content.as_ref().filter(|_| self.open)
    }

    /// What to draw and how much of it shows, also while it closes.
    pub(super) fn drawn(&self) -> Option<(&T, Fade)> {
        Some((self.content.as_ref()?, Fade { shown: self.shown(), open: self.open }))
    }

    /// Called once per frame, true while there is something left to move.
    pub(super) fn settle(&mut self, still: bool) -> bool {
        let time = if self.open { OPENING } else { CLOSING };
        let moving = !still && self.changed.is_some_and(|at| at.elapsed() < time);
        if !moving {
            self.changed = None;
            if !self.open {
                self.content = None;
            }
        }
        moving
    }

    fn shown(&self) -> f32 {
        let (goal, time) = if self.open { (1., OPENING) } else { (0., CLOSING) };
        let Some(at) = self.changed else { return goal };
        let progress = (at.elapsed().as_secs_f32() / time.as_secs_f32()).min(1.);
        // Leaving starts softly, or it would look like a jump.
        let eased = if self.open { ease_out_quint()(progress) } else { progress * progress * (3. - 2. * progress) };
        self.from + (goal - self.from) * eased
    }
}

#[derive(Clone, Copy)]
pub(super) struct Fade {
    pub(super) shown: f32,
    pub(super) open: bool,
}

impl Fade {
    /// While it closes nothing in it can be clicked any more.
    pub(super) fn apply(self, element: Div) -> Div {
        element.opacity(self.shown).when(!self.open, |d| d.child(div().absolute().inset_0().occlude()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_keeps_the_content_until_it_is_gone() {
        let mut menu = Fading::default();
        menu.open("menu");
        menu.changed = Some(Instant::now() - OPENING);
        assert!(!menu.settle(false) && menu.get() == Some(&"menu"));
        menu.close();
        assert!(menu.get().is_none() && menu.drawn().unwrap().1.shown > 0.9);
        assert!(menu.settle(false));
        menu.changed = Some(Instant::now() - CLOSING);
        assert!(!menu.settle(false) && menu.drawn().is_none());
    }

    #[test]
    fn without_animations_it_is_gone_at_once() {
        let mut menu = Fading::default();
        menu.open(());
        menu.close();
        assert!(!menu.settle(true) && menu.drawn().is_none());
    }
}
