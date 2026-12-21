// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

mod common;

use i_slint_core::input::TouchPhase;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{LogicalPosition, SharedString};

slint::slint! {
    export component TouchComponent inherits Window {
        in-out property <string> text <=> input.text;
        out property <int> cursor: input.cursor-position-byte-offset;
        out property <int> anchor: input.anchor-position-byte-offset;
        input := TextInput {
            x: 10px;
            y: 10px;
            width: 380px;
            height: 40px;
            font-size: 20px;
            single-line: true;
        }
    }
}

slint::slint! {
    export component ScrolledComponent inherits Window {
        in-out property <string> text <=> input.text;
        out property <int> cursor: input.cursor-position-byte-offset;
        out property <int> anchor: input.anchor-position-byte-offset;
        // A form that scrolls holds a press back a moment, to see whether it starts a scroll.
        Flickable {
            viewport-height: 400px;
            input := TextInput {
                x: 10px;
                y: 10px;
                width: 380px;
                height: 40px;
                font-size: 20px;
                single-line: true;
            }
        }
    }
}

fn touch(ui: &TouchComponent, phase: TouchPhase, x: f32) {
    let position = LogicalPoint::new(x, 30.0);
    ui.window().dispatch_event(WindowEvent::internal(InternalEvent::Touch {
        id: 0,
        position,
        phase,
    }));
    slint::platform::update_timers_and_animations();
}

/// Where a tap at `x` puts the cursor.
fn tapped(ui: &TouchComponent, x: f32) -> i32 {
    touch(ui, TouchPhase::Started, x);
    touch(ui, TouchPhase::Ended, x);
    ui.get_cursor()
}

#[test]
fn a_finger_drag_moves_the_cursor_and_never_selects_or_moves_text() {
    let _window = common::setup(400, 60);
    let ui = TouchComponent::new().unwrap();
    ui.show().unwrap();
    ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));

    for text in ["Misurata Medical Centre", "مركز مصراتة الطبي", "جهاز BC-5150 في المختبر"]
    {
        ui.set_text(SharedString::from(text));
        // Inside the words in each direction: past a right-to-left line's end is its start.
        let start = tapped(&ui, 20.0);
        let end = tapped(&ui, 120.0);
        assert_ne!(start, end, "{text}: a tap places the cursor at the touched character");

        // A drag across the words, as a finger scrolls or aims, from one place to another.
        touch(&ui, TouchPhase::Started, 20.0);
        for x in [50.0, 80.0, 100.0, 120.0] {
            touch(&ui, TouchPhase::Moved, x);
            assert_eq!(
                ui.get_cursor(),
                ui.get_anchor(),
                "{text}: a finger drag selects nothing at {x}"
            );
        }
        touch(&ui, TouchPhase::Ended, 120.0);
        assert_eq!(ui.get_text(), text, "{text}: a finger drag never moves the text");
        assert_eq!(
            (ui.get_cursor(), ui.get_anchor()),
            (end, end),
            "{text}: the cursor where a tap there puts it"
        );
    }
}

#[test]
fn a_mouse_drag_still_selects() {
    let _window = common::setup(400, 60);
    let ui = TouchComponent::new().unwrap();
    ui.show().unwrap();
    ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.set_text("Misurata Medical Centre".into());
    let button = PointerEventButton::Left;
    let at = |x: f32| LogicalPosition::new(x, 30.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(20.0), button });
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(200.0) });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(200.0), button });
    assert_ne!(ui.get_cursor(), ui.get_anchor(), "a mouse drag selects");
}
#[test]
fn a_fingers_double_tap_on_a_word_selects_it_where_a_mouses_two_clicks_as_far_apart_do_not() {
    let _window = common::setup(400, 60);
    let ui = TouchComponent::new().unwrap();
    ui.show().unwrap();
    ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    for (text, word) in [("Misurata Medical Centre", "Misurata"), ("مركز مصراتة الطبي", "الطبي")] {
        ui.set_text(SharedString::from(text));
        std::thread::sleep(std::time::Duration::from_millis(600));
        // Two taps further apart than a mouse's two clicks may be, as a finger taps twice on one word.
        tapped(&ui, 30.0);
        tapped(&ui, 42.0);
        let (cursor, anchor) = (ui.get_cursor(), ui.get_anchor());
        assert_ne!(cursor, anchor, "{text}: a double tap selects");
        let selected = &text[cursor.min(anchor) as usize..cursor.max(anchor) as usize];
        assert_eq!(selected, word, "{text}: the word under the finger");
        // Past the double-click interval, a tap only places the cursor again.
        std::thread::sleep(std::time::Duration::from_millis(600));
        tapped(&ui, 42.0);
        assert_eq!(ui.get_cursor(), ui.get_anchor(), "{text}: a later tap selects nothing");
    }
    std::thread::sleep(std::time::Duration::from_millis(600));
    let button = PointerEventButton::Left;
    let at = |x: f32| LogicalPosition::new(x, 30.0);
    for x in [30.0, 42.0] {
        ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(x), button });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(x), button });
    }
    assert_eq!(ui.get_cursor(), ui.get_anchor(), "a mouse's two clicks that far apart are two clicks");
}

#[test]
fn a_fingers_double_tap_selects_a_word_in_a_box_that_scrolls() {
    let _window = common::setup(400, 60);
    let ui = ScrolledComponent::new().unwrap();
    ui.show().unwrap();
    ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.set_text("Misurata Medical Centre".into());
    let tap = |x: f32| {
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            ui.window().dispatch_event(WindowEvent::internal(InternalEvent::Touch {
                id: 0,
                position: LogicalPoint::new(x, 30.0),
                phase,
            }));
            slint::platform::update_timers_and_animations();
        }
    };
    tap(30.0);
    tap(30.0);
    let (cursor, anchor) = (ui.get_cursor(), ui.get_anchor());
    assert_ne!(cursor, anchor, "a double tap in a box that scrolls selects");
    assert_eq!(&ui.get_text()[cursor.min(anchor) as usize..cursor.max(anchor) as usize], "Misurata");
}
