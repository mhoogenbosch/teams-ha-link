//! Rules for the settings fields that do not depend on Windows, so they are tested
//! headlessly on every platform.

use egui::Response;

/// Whether a connection text field applies its edits now: only when it loses focus (Enter in
/// a single-line field also gives up focus) while it has pending edits (#28).
///
/// Never on `drag_stopped`: every `TextEdit` senses drags, so selecting text with the mouse
/// would apply a half-typed value while the field still has focus.
pub fn commits(r: &Response, pending: bool) -> bool {
    pending && r.lost_focus()
}

/// What saving does with the stored (encrypted) broker password.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordChange {
    /// Leave the stored password as it is.
    Keep,
    /// Encrypt and store the typed password.
    Set,
    /// Remove the stored password.
    Clear,
}

/// Decides the password change on save. `typed`: the field was edited; `empty`: the field is
/// empty now; `clear`: the explicit "Remove password" button was used. An emptied field
/// means "unchanged": only the button removes a stored password.
pub fn password_change(typed: bool, empty: bool, clear: bool) -> PasswordChange {
    if clear {
        PasswordChange::Clear
    } else if typed && !empty {
        PasswordChange::Set
    } else {
        PasswordChange::Keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, pos2};

    #[test]
    fn emptied_password_field_keeps_the_stored_password() {
        use PasswordChange::{Clear, Keep, Set};
        assert_eq!(password_change(false, true, false), Keep);
        // Typed one character and deleted it again.
        assert_eq!(password_change(true, true, false), Keep);
        assert_eq!(password_change(true, false, false), Set);
        assert_eq!(password_change(false, true, true), Clear);
        assert_eq!(password_change(true, false, true), Clear);
    }

    #[derive(Default)]
    struct Seen {
        changed: bool,
        lost_focus: bool,
        has_focus: bool,
        drag_stopped: bool,
        rect: Option<Rect>,
    }

    struct Harness {
        ctx: Context,
        time: f64,
        text: String,
        pending: bool,
        commits: u32,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                ctx: Context::default(),
                time: 0.0,
                text: String::new(),
                pending: false,
                commits: 0,
            }
        }

        fn frame(&mut self, events: Vec<Event>) -> Seen {
            self.time += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                time: Some(self.time),
                events,
                ..RawInput::default()
            };
            let mut seen = Seen::default();
            let text = &mut self.text;
            let mut out = self.ctx.run_ui(input, |ui| {
                let r = ui.add(egui::TextEdit::singleline(text).desired_width(300.0));
                seen = Seen {
                    changed: r.changed(),
                    lost_focus: r.lost_focus(),
                    has_focus: r.has_focus(),
                    drag_stopped: r.drag_stopped(),
                    rect: Some(r.rect),
                };
                if r.changed() {
                    self.pending = true;
                }
                if commits(&r, self.pending) {
                    self.pending = false;
                    self.commits += 1;
                }
            });
            out.textures_delta.clear();
            seen
        }

        fn press(&mut self, pos: Pos2, pressed: bool) -> Seen {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::default(),
                },
            ])
        }

        fn click(&mut self, pos: Pos2) -> Seen {
            self.press(pos, true);
            self.press(pos, false)
        }
    }

    /// Selecting text with the mouse in a focused connection field must not apply it; only
    /// leaving the field does (Fable release review of #28).
    #[test]
    fn selecting_text_with_the_mouse_does_not_commit() {
        let mut h = Harness::new();
        let rect = h.frame(Vec::new()).rect.expect("field drawn");
        let y = rect.center().y;
        h.click(pos2(rect.left() + 10.0, y));
        let typed = h.frame(vec![Event::Text("mqtt.exa".to_owned())]);
        assert!(typed.changed && typed.has_focus);
        assert!(h.pending);

        // Drag-select inside the field while it keeps focus.
        let mut drag_stopped = false;
        h.press(pos2(rect.left() + 5.0, y), true);
        for x in [20.0, 40.0, 60.0] {
            let s = h.frame(vec![Event::PointerMoved(pos2(rect.left() + x, y))]);
            drag_stopped |= s.drag_stopped;
        }
        let s = h.press(pos2(rect.left() + 60.0, y), false);
        drag_stopped |= s.drag_stopped;
        let after = h.frame(Vec::new());
        drag_stopped |= after.drag_stopped;
        assert!(drag_stopped, "the test must exercise the end of a drag");
        assert!(after.has_focus && !after.lost_focus);
        assert_eq!(h.commits, 0, "a mouse selection applied a half-typed value");
        assert!(h.pending);

        // Leaving the field applies the edit, once.
        h.click(pos2(390.0, 190.0));
        let after = h.frame(Vec::new());
        assert!(!after.has_focus);
        assert_eq!(h.commits, 1);
        assert!(!h.pending);
    }
}
