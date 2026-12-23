use ironrdp_input::{MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use serde::Deserialize;

/// One input event from the webview; positions are in desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    /// A set-1 scancode; `extended` for the E0 keys.
    Key {
        code: u8,
        extended: bool,
        down: bool,
    },
    /// A character without a scancode (IME, dead keys).
    Unicode {
        ch: char,
        down: bool,
    },
    Move {
        x: u16,
        y: u16,
    },
    /// `button` is the DOM button number: 0 left, 1 middle, 2 right, 3 back, 4 forward.
    Button {
        button: u8,
        down: bool,
    },
    /// 120 per notch; positive scrolls up (vertical) or right (horizontal).
    Wheel {
        vertical: bool,
        delta: i16,
    },
}

impl InputEvent {
    /// The IronRDP operation; `None` for a mouse button RDP doesn't know.
    pub fn operation(self) -> Option<Operation> {
        Some(match self {
            Self::Key {
                code,
                extended,
                down,
            } => {
                let key = Scancode::from_u8(extended, code);
                if down {
                    Operation::KeyPressed(key)
                } else {
                    Operation::KeyReleased(key)
                }
            }
            Self::Unicode { ch, down: true } => Operation::UnicodeKeyPressed(ch),
            Self::Unicode { ch, down: false } => Operation::UnicodeKeyReleased(ch),
            Self::Move { x, y } => Operation::MouseMove(MousePosition { x, y }),
            Self::Button { button, down } => {
                let button = MouseButton::from_web_button(button)?;
                if down {
                    Operation::MouseButtonPressed(button)
                } else {
                    Operation::MouseButtonReleased(button)
                }
            }
            Self::Wheel { vertical, delta } => Operation::WheelRotations(WheelRotations {
                is_vertical: vertical,
                rotation_units: delta,
            }),
        })
    }
}

/// The lock keys as the webview sees them when the canvas gets the focus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct LockKeys {
    pub caps: bool,
    pub num: bool,
    pub scroll: bool,
}

/// Every run of mouse moves becomes its last move; keys, clicks and the wheel keep their
/// order.
pub fn coalesce(events: Vec<InputEvent>) -> Vec<InputEvent> {
    let mut out: Vec<InputEvent> = Vec::with_capacity(events.len());
    for event in events {
        match (out.last_mut(), event) {
            (Some(last @ InputEvent::Move { .. }), InputEvent::Move { .. }) => *last = event,
            _ => out.push(event),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(x: u16, y: u16) -> InputEvent {
        InputEvent::Move { x, y }
    }

    fn key(code: u8, down: bool) -> InputEvent {
        InputEvent::Key {
            code,
            extended: false,
            down,
        }
    }

    #[test]
    fn runs_of_moves_keep_only_the_last() {
        let events = vec![
            mv(1, 1),
            mv(2, 2),
            key(0x1e, true),
            mv(3, 3),
            mv(4, 4),
            key(0x1e, false),
        ];
        assert_eq!(
            coalesce(events),
            vec![mv(2, 2), key(0x1e, true), mv(4, 4), key(0x1e, false)]
        );
    }

    #[test]
    fn clicks_and_keys_are_never_merged() {
        let click = |down| InputEvent::Button { button: 0, down };
        let events = vec![click(true), click(false), click(true), click(false)];
        assert_eq!(coalesce(events.clone()), events);
        assert!(coalesce(vec![]).is_empty());
    }

    #[test]
    fn events_read_from_the_webview_json() {
        let events: Vec<InputEvent> = serde_json::from_str(
            r#"[{"type":"key","code":29,"extended":true,"down":true},
                {"type":"unicode","ch":"é","down":true},
                {"type":"move","x":10,"y":20},
                {"type":"button","button":2,"down":false},
                {"type":"wheel","vertical":true,"delta":-120}]"#,
        )
        .unwrap();
        assert_eq!(
            events,
            vec![
                InputEvent::Key {
                    code: 29,
                    extended: true,
                    down: true
                },
                InputEvent::Unicode {
                    ch: 'é',
                    down: true
                },
                mv(10, 20),
                InputEvent::Button {
                    button: 2,
                    down: false
                },
                InputEvent::Wheel {
                    vertical: true,
                    delta: -120
                },
            ]
        );
    }

    #[test]
    fn operations_map_the_scancode_and_the_buttons() {
        let Some(Operation::KeyPressed(code)) = InputEvent::Key {
            code: 0x5b,
            extended: true,
            down: true,
        }
        .operation() else {
            panic!("not a key press");
        };
        assert_eq!(code.as_u16(), 0xE05B);
        assert!(matches!(
            InputEvent::Button {
                button: 2,
                down: true
            }
            .operation(),
            Some(Operation::MouseButtonPressed(MouseButton::Right))
        ));
        assert!(
            InputEvent::Button {
                button: 7,
                down: true
            }
            .operation()
            .is_none()
        );
    }
}
