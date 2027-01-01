use super::*;
use fastframe_fonts::Weight;
use hexu_navigation_api::{TerminalAction, TerminalControl, TerminalKey, TerminalModifier};
pub(super) use hexu_navigation_api::{TerminalKeys, TerminalModifiers};

pub(super) const MOBILE: bool = cfg!(any(target_os = "ios", target_os = "android"));
pub(super) fn lifecycle_epoch() -> u64 {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        crate::mobile::terminal_lifecycle_epoch()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        0
    }
}

/// Retained Android panes can skip drawing between inputs while keeping focus.
pub(super) fn attachment_changed(
    previous: Option<(u64, u64, u64)>,
    current: (u64, u64, u64),
    retained: bool,
) -> bool {
    let (generation, frame, epoch) = current;
    previous.is_none_or(|(previous_generation, previous_frame, previous_epoch)| {
        previous_generation != generation
            || previous_epoch != epoch
            || (!retained && frame.saturating_sub(previous_frame) > 1)
    })
}

const TARGET: f32 = 44.0;
const GAP: f32 = 4.0;

pub(super) fn reserve(
    keys: &dyn TerminalKeys,
    viewport_width: f32,
    pane: &mut Rect,
) -> (Rect, &'static [&'static [TerminalControl]]) {
    let rows = keys.rows(viewport_width < 660.0, f64::from(pane.width()));
    let height = rows.len() as f32 * (TARGET + GAP) + GAP;
    let top = (pane.bottom() - height).max(pane.top() + pane.height().min(TARGET));
    let bar = Rect::from_min_max(egui::pos2(pane.left(), top), pane.max);
    pane.max.y = top;
    (bar, rows)
}

pub(super) fn show(
    ui: &mut Ui,
    bar: Rect,
    rows: &[&[TerminalControl]],
    p: &Palette,
    modifiers: TerminalModifiers,
    keyboard_visible: bool,
    can_type: bool,
    can_paste: bool,
) -> (Option<TerminalControl>, bool) {
    let painter = ui.painter().with_clip_rect(bar);
    painter.rect_filled(bar, 0.0, p.surface0);
    painter.hline(bar.x_range(), bar.top(), Stroke::new(1.0, p.border));
    let row_height = ((bar.height() - GAP) / rows.len() as f32 - GAP).max(0.0);
    let mut pressed = None;
    let mut pointer_down = false;
    for (y, row) in rows.iter().enumerate() {
        let width = ((bar.width() - GAP) / row.len() as f32 - GAP).max(0.0);
        for (x, &control) in row.iter().enumerate() {
            let rect = Rect::from_min_size(
                bar.min
                    + Vec2::new(
                        GAP + x as f32 * (width + GAP),
                        GAP + y as f32 * (row_height + GAP),
                    ),
                Vec2::new(width, row_height),
            );
            let (label, spoken, icon) = presentation(control, keyboard_visible);
            let selected = match control {
                TerminalControl::Modifier(TerminalModifier::Ctrl) => modifiers.ctrl,
                TerminalControl::Modifier(TerminalModifier::Alt) => modifiers.alt,
                TerminalControl::Modifier(TerminalModifier::Shift) => modifiers.shift,
                TerminalControl::KeyboardToggle => keyboard_visible,
                _ => false,
            };
            let enabled = match control {
                TerminalControl::KeyboardToggle => true,
                TerminalControl::Paste => can_paste,
                _ => can_type,
            };
            let response = ui.interact(
                rect,
                ui.scope_id().with((
                    "terminal-key",
                    if icon == Some(Icon::Keyboard) {
                        "Keyboard"
                    } else {
                        spoken
                    },
                )),
                if enabled {
                    Sense::CLICK
                } else {
                    Sense::hover()
                },
            );
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, spoken)
            });
            pointer_down |= response.is_pointer_button_down_on();
            let (fill, ink) = if selected && enabled {
                (p.accent, p.on_accent(p.accent))
            } else if enabled {
                (p.surface1, p.foreground)
            } else {
                (p.surface0, p.foreground_muted)
            };
            painter.rect(
                rect,
                6.0,
                fill,
                Stroke::new(1.0, p.border),
                StrokeKind::Inside,
            );
            if let Some(icon) = icon {
                crate::ui::widgets::paint_icon_at(
                    ui.ctx(),
                    &painter,
                    icon,
                    rect.center(),
                    16.0,
                    ink,
                );
            } else {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    ui_font(Weight::Medium, 13.0),
                    ink,
                );
            }
            if enabled && response.clicked() {
                pressed = Some(control);
            }
        }
    }
    (pressed, pointer_down)
}

pub(super) fn floating_copy(ui: &Ui, pane: Rect, p: &Palette) -> egui::Response {
    let rect = Rect::from_min_size(
        pane.right_bottom() - Vec2::splat(TARGET + GAP),
        Vec2::splat(TARGET),
    )
    .intersect(pane);
    let response = ui.interact(
        rect,
        ui.scope_id().with("terminal-floating-copy"),
        Sense::CLICK,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Copy selection"));
    ui.painter().rect(
        rect,
        6.0,
        p.surface1,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    paint_icon(ui, Icon::Copy, rect.center(), 16.0, p.foreground);
    response
}

fn presentation(
    control: TerminalControl,
    keyboard_visible: bool,
) -> (&'static str, &'static str, Option<Icon>) {
    match control {
        TerminalControl::Key(TerminalKey::Esc) => ("Esc", "Escape", None),
        TerminalControl::Key(TerminalKey::Tab) => ("Tab", "Tab", None),
        TerminalControl::Key(TerminalKey::Up) => ("↑", "Up arrow", None),
        TerminalControl::Key(TerminalKey::Left) => ("←", "Left arrow", None),
        TerminalControl::Key(TerminalKey::Down) => ("↓", "Down arrow", None),
        TerminalControl::Key(TerminalKey::Right) => ("→", "Right arrow", None),
        TerminalControl::Key(TerminalKey::Enter) => ("Enter", "Enter", None),
        TerminalControl::Modifier(TerminalModifier::Ctrl) => ("Ctrl", "Control", None),
        TerminalControl::Modifier(TerminalModifier::Alt) => ("Alt", "Alt", None),
        TerminalControl::Modifier(TerminalModifier::Shift) => ("Shift", "Shift", None),
        TerminalControl::Paste => ("", "Paste", Some(Icon::ClipboardPaste)),
        TerminalControl::KeyboardToggle => (
            "",
            if keyboard_visible {
                "Hide keyboard"
            } else {
                "Show keyboard"
            },
            Some(Icon::Keyboard),
        ),
    }
}

pub(super) fn key_action(action: TerminalAction) -> Option<(KeyCode, TerminalModifiers)> {
    let TerminalAction::Key { key, modifiers } = action else {
        return None;
    };
    let code = match key {
        TerminalKey::Esc => KeyCode::Escape,
        TerminalKey::Tab => KeyCode::Tab,
        TerminalKey::Up => KeyCode::ArrowUp,
        TerminalKey::Left => KeyCode::ArrowLeft,
        TerminalKey::Down => KeyCode::ArrowDown,
        TerminalKey::Right => KeyCode::ArrowRight,
        TerminalKey::Enter => KeyCode::Enter,
    };
    Some((code, modifiers))
}

pub(super) fn bits(modifiers: TerminalModifiers) -> u16 {
    (if modifiers.ctrl { key_mods::CTRL } else { 0 })
        | (if modifiers.alt { key_mods::ALT } else { 0 })
        | (if modifiers.shift { key_mods::SHIFT } else { 0 })
}

pub(super) fn tap(
    grid: &mut crate::terminal::Terminal,
    output: &mut Vec<String>,
    input: KeyInput<'_>,
) {
    output.push(grid.key(input));
    output.push(grid.key(KeyInput {
        action: KeyAction::Release,
        text: "",
        ..input
    }));
}

/// IME commits may carry just text. Resolve a single ASCII character to the same key
/// Ghostty receives for a physical key, and preserve multi-character or Unicode text.
pub(super) fn modified_text(
    grid: &mut crate::terminal::Terminal,
    output: &mut Vec<String>,
    text: &str,
    mods: u16,
) -> bool {
    if mods == 0 || text.len() != 1 || !text.is_ascii() {
        return false;
    }
    let byte = text.as_bytes()[0];
    let (key, unshifted) = match byte {
        b'\r' | b'\n' => (KeyCode::Enter, None),
        b'\t' => (KeyCode::Tab, None),
        b'\x08' | b'\x7f' => (KeyCode::Backspace, None),
        b'\x1b' => (KeyCode::Escape, None),
        b' '..=b'~' => {
            let index = UNSHIFTED
                .as_bytes()
                .iter()
                .position(|&ch| ch == byte)
                .or_else(|| SHIFTED.as_bytes().iter().position(|&ch| ch == byte));
            let Some(index) = index else { return false };
            (
                ghostty_key(ASCII_KEYS[index]),
                Some(char::from(UNSHIFTED.as_bytes()[index])),
            )
        }
        _ => return false,
    };
    let mut display = [0; 1];
    let text = if unshifted.is_some() {
        let byte = if mods & key_mods::SHIFT != 0 {
            UNSHIFTED
                .as_bytes()
                .iter()
                .position(|&ch| Some(char::from(ch)) == unshifted)
                .map_or(byte, |index| SHIFTED.as_bytes()[index])
        } else {
            byte
        };
        display[0] = byte;
        std::str::from_utf8(&display).unwrap_or_default()
    } else {
        ""
    };
    tap(
        grid,
        output,
        KeyInput {
            key,
            mods,
            unshifted,
            text,
            ..Default::default()
        },
    );
    true
}

const UNSHIFTED: &str = "abcdefghijklmnopqrstuvwxyz1234567890`-=[]\\;',./ ";
const SHIFTED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()~_+{}|:\"<>? ";
const ASCII_KEYS: [Key; 48] = [
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
    Key::Num0,
    Key::Backtick,
    Key::Minus,
    Key::Equals,
    Key::OpenBracket,
    Key::CloseBracket,
    Key::Backslash,
    Key::Semicolon,
    Key::Quote,
    Key::Comma,
    Key::Period,
    Key::Slash,
    Key::Space,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_frames_keep_only_the_same_terminal_attachment() {
        let previous = Some((5, 2, 8));
        assert!(!attachment_changed(previous, (5, 12, 8), true));
        assert!(attachment_changed(previous, (5, 12, 8), false));
        assert!(attachment_changed(previous, (6, 12, 8), true));
        assert!(attachment_changed(previous, (5, 12, 9), true));
        assert!(attachment_changed(None, (5, 12, 8), true));
    }

    #[test]
    fn accessory_reserves_space_at_the_bottom_of_the_terminal() {
        let keys = crate::connection::terminal_keys().unwrap();
        for (width, columns, row_count) in
            [(299.0, 3, 4), (300.0, 6, 2), (659.0, 6, 2), (660.0, 12, 1)]
        {
            let mut pane = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 500.0));
            let (bar, rows) = reserve(keys, width, &mut pane);
            assert_eq!(rows.len(), row_count);
            assert!(rows.iter().all(|row| row.len() == columns));
            assert_eq!(bar.bottom(), 500.0);
            assert_eq!(bar.top(), pane.bottom());
        }
    }

    #[test]
    fn software_commit_consumes_ctrl_once_and_preserves_other_text() {
        let keys = crate::connection::terminal_keys().unwrap();
        let mut grid = crate::terminal::Terminal::new(4, 20).unwrap();
        let mut modifiers = TerminalModifiers::default();
        let mut held = Vec::new();
        let mut preedit = None;
        let mut interrupt = false;
        let mut out = Vec::new();
        keys.press(
            &mut modifiers,
            TerminalControl::Modifier(TerminalModifier::Ctrl),
        );

        encode_events_with_ime(
            &mut grid,
            &mut held,
            &mut preedit,
            0,
            &mut interrupt,
            true,
            Some((keys, &mut modifiers)),
            &[
                egui::Event::Ime(egui::ImeEvent::Preedit {
                    text: "c".into(),
                    active_range_chars: None,
                }),
                egui::Event::Ime(egui::ImeEvent::Commit("c".into())),
                egui::Event::Text("c".into()),
            ],
            &mut out,
            |_| {},
            || None,
        );
        assert_eq!(out.concat(), "\x03c");
        assert_eq!(modifiers, TerminalModifiers::default());

        keys.press(
            &mut modifiers,
            TerminalControl::Modifier(TerminalModifier::Alt),
        );
        out.clear();
        encode_events_with_ime(
            &mut grid,
            &mut held,
            &mut preedit,
            0,
            &mut interrupt,
            true,
            Some((keys, &mut modifiers)),
            &[
                egui::Event::Ime(egui::ImeEvent::Commit("日本".into())),
                egui::Event::Text("c".into()),
            ],
            &mut out,
            |_| {},
            || None,
        );
        assert_eq!(out.concat(), "日本c");
    }

    #[test]
    fn paired_software_key_and_text_dispatch_once() {
        let keys = crate::connection::terminal_keys().unwrap();
        let mut grid = crate::terminal::Terminal::new(4, 20).unwrap();
        let mut modifiers = TerminalModifiers {
            ctrl: true,
            ..Default::default()
        };
        let mut held = Vec::new();
        let mut out = Vec::new();
        let event = |pressed| egui::Event::Key {
            key: Key::C,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        encode_events_with_ime(
            &mut grid,
            &mut held,
            &mut None,
            0,
            &mut false,
            true,
            Some((keys, &mut modifiers)),
            &[event(true), egui::Event::Text("c".into()), event(false)],
            &mut out,
            |_| {},
            || None,
        );
        assert_eq!(out.concat(), "\x03");
        assert_eq!(modifiers, TerminalModifiers::default());
        assert!(held.is_empty());
    }

    #[test]
    fn accessory_modifiers_encode_software_commits() {
        use TerminalModifier::{Alt, Ctrl, Shift};

        let keys = crate::connection::terminal_keys().unwrap();
        let mut grid = crate::terminal::Terminal::new(4, 20).unwrap();
        let cases: &[(&[TerminalModifier], &str)] = &[
            (&[Shift], "Cc"),
            (&[Alt], "\x1bcc"),
            (&[Ctrl, Alt], "\x1b\x03c"),
        ];

        for &(armed, expected) in cases {
            let mut modifiers = TerminalModifiers::default();
            for &modifier in armed {
                keys.press(&mut modifiers, TerminalControl::Modifier(modifier));
            }
            let commit = egui::Event::Ime(egui::ImeEvent::Commit("c".into()));
            let mut out = Vec::new();
            encode_events_with_ime(
                &mut grid,
                &mut Vec::new(),
                &mut None,
                0,
                &mut false,
                true,
                Some((keys, &mut modifiers)),
                &[commit.clone(), commit],
                &mut out,
                |_| {},
                || None,
            );

            assert_eq!(out.concat(), expected, "{armed:?}");
            assert_eq!(modifiers, TerminalModifiers::default());
        }
    }

    #[test]
    fn accessory_shift_tab_consumes_shift() {
        let keys = crate::connection::terminal_keys().unwrap();
        let mut grid = crate::terminal::Terminal::new(4, 20).unwrap();
        let mut modifiers = TerminalModifiers::default();
        let mut out = Vec::new();
        keys.press(
            &mut modifiers,
            TerminalControl::Modifier(TerminalModifier::Shift),
        );

        for _ in 0..2 {
            let action = keys.press(&mut modifiers, TerminalControl::Key(TerminalKey::Tab));
            let (key, applied_modifiers) = key_action(action).unwrap();
            tap(
                &mut grid,
                &mut out,
                KeyInput {
                    key,
                    mods: bits(applied_modifiers),
                    ..Default::default()
                },
            );
        }

        assert_eq!(out.concat(), "\x1b[Z\t");
        assert_eq!(modifiers, TerminalModifiers::default());
    }

    #[test]
    fn accessory_arrows_use_application_cursor_and_kitty_encoding() {
        let keys = crate::connection::terminal_keys().unwrap();
        let mut grid = crate::terminal::Terminal::new(4, 20).unwrap();
        let mut modifiers = TerminalModifiers::default();
        let mut out = Vec::new();
        let mut up = |grid: &mut crate::terminal::Terminal| {
            let action = keys.press(&mut modifiers, TerminalControl::Key(TerminalKey::Up));
            let (key, modifiers) = key_action(action).unwrap();
            out.clear();
            tap(
                grid,
                &mut out,
                KeyInput {
                    key,
                    mods: bits(modifiers),
                    ..Default::default()
                },
            );
            out.concat()
        };
        assert_eq!(up(&mut grid), "\x1b[A");
        grid.write(b"\x1b[?1h");
        assert_eq!(up(&mut grid), "\x1bOA");
        grid.write(b"\x1b[>3u");
        assert!(up(&mut grid).contains(":3"), "Kitty key release");
    }
}
