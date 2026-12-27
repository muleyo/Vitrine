use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId,
    InspectorElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, Pixels, Point,
    ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection, Window, actions, div, fill,
    point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme;

actions!(field, [Backspace, Delete, Left, Right, SelectLeft, SelectRight, SelectAll, Home, End, Paste, Copy, Cut, Submit]);

pub fn key_bindings() -> Vec<KeyBinding> {
    let context = Some("Field");
    vec![
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("enter", Submit, context),
    ]
}

pub struct Submitted(pub String);

pub struct Edited(pub String);

/// Single-line text field.
pub struct Field {
    focus: FocusHandle,
    text: String,
    hint: SharedString,
    anchor: usize,
    caret: usize,
    composing: Option<Range<usize>>,
    painted: Option<(ShapedLine, Bounds<Pixels>)>,
}

impl EventEmitter<Submitted> for Field {}
impl EventEmitter<Edited> for Field {}

impl Field {
    pub fn new(hint: &'static str, text: String, cx: &mut Context<Self>) -> Self {
        let end = text.len();
        Self {
            focus: cx.focus_handle(),
            text,
            hint: hint.into(),
            anchor: end,
            caret: end,
            composing: None,
            painted: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replaces the text and selects it, ready to be typed over.
    pub fn set(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        self.composing = None;
        self.anchor = 0;
        self.caret = self.text.len();
        cx.notify();
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn place(&mut self, caret: usize, extend: bool, cx: &mut Context<Self>) {
        self.caret = caret;
        if !extend {
            self.anchor = caret;
        }
        cx.notify();
    }

    fn before(&self, at: usize) -> usize {
        self.text[..at].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize) -> usize {
        self.text[at..].graphemes(true).next().map_or(at, |g| at + g.len())
    }

    fn splice(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), new);
        self.composing = None;
        self.place(range.start + new.len(), false, cx);
        cx.emit(Edited(self.text.trim().to_owned()));
    }

    fn erase(&mut self, to: usize, cx: &mut Context<Self>) {
        let mut range = self.selection();
        if range.is_empty() {
            range = to.min(self.caret)..to.max(self.caret);
        }
        self.splice(range, "", cx);
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        let range = self.selection();
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[range].to_owned()));
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        match &self.painted {
            Some((line, bounds)) if !self.text.is_empty() => {
                line.closest_index_for_x(position.x - bounds.left()).min(self.text.len())
            }
            _ => 0,
        }
    }

    fn to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf16_len(&self.text[..range.start])..utf16_len(&self.text[..range.end])
    }

    fn to_utf8(&self, range: &Range<usize>) -> Range<usize> {
        utf8_offset(&self.text, range.start)..utf8_offset(&self.text, range.end)
    }

    fn edit_range(&self, requested: Option<Range<usize>>) -> Range<usize> {
        requested
            .map(|r| self.to_utf8(&r))
            .or_else(|| self.composing.clone())
            .unwrap_or_else(|| self.selection())
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn utf8_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += ch.len_utf16();
    }
    text.len()
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.to_utf8(&range);
        *actual = Some(self.to_utf16(&range));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16(&self.selection()),
            reversed: self.caret < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composing.as_ref().map(|r| self.to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.composing = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.edit_range(range);
        self.splice(range, new, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        _selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.edit_range(range);
        let start = range.start;
        self.splice(range, new, cx);
        self.composing = (!new.is_empty()).then(|| start..start + new.len());
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.to_utf8(&range);
        let (line, _) = self.painted.as_ref()?;
        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(range.start), bounds.top()),
            point(bounds.left() + line.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(utf16_len(&self.text[..self.index_at(position)]))
    }
}

impl Focusable for Field {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Field {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Field")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .w_full()
            .overflow_hidden()
            .on_action(cx.listener(|f, _: &Backspace, _, cx| f.erase(f.before(f.caret), cx)))
            .on_action(cx.listener(|f, _: &Delete, _, cx| f.erase(f.after(f.caret), cx)))
            .on_action(cx.listener(|f, _: &Left, _, cx| {
                let range = f.selection();
                let to = if range.is_empty() { f.before(f.caret) } else { range.start };
                f.place(to, false, cx)
            }))
            .on_action(cx.listener(|f, _: &Right, _, cx| {
                let range = f.selection();
                let to = if range.is_empty() { f.after(f.caret) } else { range.end };
                f.place(to, false, cx)
            }))
            .on_action(cx.listener(|f, _: &SelectLeft, _, cx| f.place(f.before(f.caret), true, cx)))
            .on_action(cx.listener(|f, _: &SelectRight, _, cx| f.place(f.after(f.caret), true, cx)))
            .on_action(cx.listener(|f, _: &SelectAll, _, cx| {
                f.anchor = 0;
                f.place(f.text.len(), true, cx)
            }))
            .on_action(cx.listener(|f, _: &Home, _, cx| f.place(0, false, cx)))
            .on_action(cx.listener(|f, _: &End, _, cx| f.place(f.text.len(), false, cx)))
            .on_action(cx.listener(|f, _: &Copy, _, cx| f.copy_selection(cx)))
            .on_action(cx.listener(|f, _: &Cut, _, cx| {
                f.copy_selection(cx);
                f.splice(f.selection(), "", cx)
            }))
            .on_action(cx.listener(|f, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    f.splice(f.selection(), text.replace(['\r', '\n'], " ").trim(), cx)
                }
            }))
            .on_action(cx.listener(|f, _: &Submit, _, cx| cx.emit(Submitted(f.text.trim().to_owned()))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|f, event: &MouseDownEvent, window, cx| {
                    window.focus(&f.focus, cx);
                    f.place(f.index_at(event.position), event.modifiers.shift, cx)
                }),
            )
            .child(FieldLine(cx.entity()))
    }
}

struct FieldLine(Entity<Field>);

impl Element for FieldLine {
    type RequestLayoutState = ();
    type PrepaintState = Option<ShapedLine>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let field = self.0.read(cx);
        let style = window.text_style();
        let (text, color) = if field.text.is_empty() {
            (field.hint.clone(), theme::faint())
        } else {
            (field.text.clone().into(), style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        Some(window.text_system().shape_line(text, font_size, &[run], None))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        line: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(line) = line.take() else { return };
        let field = self.0.read(cx);
        let (focus, selection, caret) = (field.focus.clone(), field.selection(), field.caret);
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);

        let x = |index| bounds.left() + line.x_for_index(index);
        if !selection.is_empty() {
            let area = Bounds::from_corners(
                point(x(selection.start), bounds.top()),
                point(x(selection.end), bounds.bottom()),
            );
            window.paint_quad(fill(area, theme::accent().opacity(0.35)));
        }
        if let Err(e) = line.paint(bounds.origin, window.line_height(), TextAlign::Left, None, window, cx) {
            log::warn!("text field: {e}");
        }
        if focus.is_focused(window) {
            let area = Bounds::new(point(x(caret), bounds.top()), size(px(1.5), bounds.size.height));
            window.paint_quad(fill(area, theme::accent()));
        }
        self.0.update(cx, |field, _| field.painted = Some((line, bounds)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_land_on_char_boundaries() {
        let text = "aß🎧z";
        assert_eq!(utf16_len(text), 5);
        assert_eq!(utf8_offset(text, 2), 3);
        assert_eq!(utf8_offset(text, 4), 7);
        assert_eq!(utf8_offset(text, 99), text.len());
    }
}
