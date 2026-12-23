// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! The focused `TextInput` as UIKit's `UITextInput`, so that iOS's own text interaction edits it:
//! the cursor's and a selection's handles, the Cut, Copy, Paste and Select All menu, the
//! magnifier, autocorrection, marked text and a hardware keyboard's editing keys.
//!
//! One view covers the window and takes touches only over the focused text input, so a touch
//! elsewhere reaches winit's view below it. Slint keeps drawing the text, its cursor and its
//! selection; UIKit's own cursor and highlight are hidden, its handles, menu and magnifier stay.
//! UIKit counts in UTF-16 code units, Slint in UTF-8 bytes: positions here are UTF-16 offsets
//! into the `TextInput`'s text.

// cSpell: ignore Subview Superview

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use i_slint_core::SharedString;
use i_slint_core::input::{InternalKeyEvent, KeyEventType, key_codes};
use i_slint_core::items::{
    CapitalizationMode, InputMethodHints, InputType, ItemRc, TextCursorAffinity, TextInput,
};
use i_slint_core::lengths::{LogicalPoint, LogicalRect, LogicalSize, LogicalVector};
use i_slint_core::platform::WindowEvent;
use i_slint_core::window::{WindowAdapter, WindowInner};
use objc2::rc::{Retained, Weak as ObjcWeak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{
    NSArray, NSComparisonResult, NSDictionary, NSObjectProtocol, NSPoint as CGPoint, NSRange,
    NSRect as CGRect, NSSet, NSSize as CGSize, NSString,
};
use objc2_ui_kit::{
    NSWritingDirection, UIEditMenuConfiguration, UIEditMenuInteraction, UIEvent, UIKeyInput,
    UIKeyboardType, UIResponder, UIReturnKeyType, UITextAutocapitalizationType,
    UITextAutocorrectionType, UITextInlinePredictionType, UITextInput, UITextInputDelegate,
    UITextInputStringTokenizer, UITextInputTokenizer, UITextInputTraits, UITextInteraction,
    UITextInteractionMode, UITextLayoutDirection, UITextPosition, UITextRange,
    UITextSelectionDisplayInteraction, UITextSelectionRect, UITextSpellCheckingType,
    UITextStorageDirection, UITouch, UIView,
};

use crate::winitwindowadapter::WinitWindowAdapter;

/// The focused `TextInput` of a `Focused`, for the statement it is used in.
macro_rules! text_input {
    ($focused:expr) => {
        $focused.item.downcast::<TextInput>().unwrap().as_pin_ref()
    };
}

/// How far around the cursor, in logical pixels, a touch grabs it or a selection handle.
const HANDLE_REACH: f32 = 28.;

define_class!(
    /// A place in the text: a UTF-16 offset.
    #[unsafe(super = UITextPosition)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<usize>]
    struct TextPosition;

    /// UIKit compares positions and ranges by value, such as to tell a tap on the caret,
    /// which shows the edit menu, from a tap that moves it.
    unsafe impl NSObjectProtocol for TextPosition {
        #[unsafe(method(isEqual:))]
        fn is_equal(&self, other: Option<&AnyObject>) -> bool {
            other.and_then(|o| o.downcast_ref::<Self>()).is_some_and(|o| o.ivars() == self.ivars())
        }

        #[unsafe(method(hash))]
        fn hash(&self) -> usize {
            self.ivars().get()
        }
    }
);

impl TextPosition {
    fn new(mtm: MainThreadMarker, offset: usize) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(offset));
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    /// A run of the text between two UTF-16 offsets, start before end.
    #[unsafe(super = UITextRange)]
    #[thread_kind = MainThreadOnly]
    #[ivars = (usize, usize)]
    struct TextRange;

    /// See `TextPosition`.
    unsafe impl NSObjectProtocol for TextRange {
        #[unsafe(method(isEqual:))]
        fn is_equal(&self, other: Option<&AnyObject>) -> bool {
            other.and_then(|o| o.downcast_ref::<Self>()).is_some_and(|o| o.ivars() == self.ivars())
        }

        #[unsafe(method(hash))]
        fn hash(&self) -> usize {
            self.ivars().0 ^ self.ivars().1.rotate_left(16)
        }
    }

    impl TextRange {
        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            Retained::into_super(TextPosition::new(self.mtm(), self.ivars().0))
        }

        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            Retained::into_super(TextPosition::new(self.mtm(), self.ivars().1))
        }

        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool {
            self.ivars().0 == self.ivars().1
        }
    }
);

impl TextRange {
    fn ui(mtm: MainThreadMarker, a: usize, b: usize) -> Retained<UITextRange> {
        let this = Self::alloc(mtm).set_ivars((a.min(b), a.max(b)));
        Retained::into_super(unsafe { msg_send![super(this), init] })
    }
}

struct SelectionRectIvars {
    rect: CGRect,
    contains_start: bool,
    contains_end: bool,
    right_to_left: bool,
}

define_class!(
    /// One line's part of a selection, which UIKit places the selection's handles by.
    #[unsafe(super = UITextSelectionRect)]
    #[thread_kind = MainThreadOnly]
    #[ivars = SelectionRectIvars]
    struct SelectionRect;

    unsafe impl NSObjectProtocol for SelectionRect {}

    impl SelectionRect {
        #[unsafe(method(rect))]
        fn rect(&self) -> CGRect {
            self.ivars().rect
        }

        #[unsafe(method(writingDirection))]
        fn writing_direction(&self) -> NSWritingDirection {
            if self.ivars().right_to_left {
                NSWritingDirection::RightToLeft
            } else {
                NSWritingDirection::LeftToRight
            }
        }

        #[unsafe(method(containsStart))]
        fn contains_start(&self) -> bool {
            self.ivars().contains_start
        }

        #[unsafe(method(containsEnd))]
        fn contains_end(&self) -> bool {
            self.ivars().contains_end
        }

        #[unsafe(method(isVertical))]
        fn is_vertical(&self) -> bool {
            false
        }
    }
);

impl SelectionRect {
    fn ui(mtm: MainThreadMarker, ivars: SelectionRectIvars) -> Retained<UITextSelectionRect> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        Retained::into_super(unsafe { msg_send![super(this), init] })
    }
}

pub(crate) struct TextInputViewIvars {
    adapter: Weak<WinitWindowAdapter>,
    input_delegate: RefCell<Option<ObjcWeak<ProtocolObject<dyn UITextInputDelegate>>>>,
    /// The text UIKit marked as still being composed, as UTF-16 offsets; it is in the text.
    marked: Cell<Option<(usize, usize)>>,
    /// Set while UIKit is changing the text or the selection, which UIKit must not be told of.
    in_uikit: Cell<bool>,
    /// Where the touch going on began, when it began on a handle or the cursor: it is UIKit's alone.
    grabbed: Cell<Option<(CGPoint, std::time::Instant)>>,
    /// Shows the edit menu on a tap on the cursor, which `UITextInteraction` leaves to its text view.
    menu: OnceCell<Retained<UIEditMenuInteraction>>,
    input_type: Cell<InputType>,
    hints: RefCell<InputMethodHints>,
    tokenizer: OnceCell<Retained<UITextInputStringTokenizer>>,
    /// Set while UIKit is told of a change Slint made.
    telling: Cell<bool>,
    /// The text UIKit was last told of; none when a new input took the focus.
    told_text: RefCell<Option<SharedString>>,
}

define_class!(
    #[unsafe(super(UIView, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TextInputViewIvars]
    pub(crate) struct TextInputView;

    unsafe impl NSObjectProtocol for TextInputView {}

    impl TextInputView {
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            true
        }

        // The edit menu UIKit shows over a selection or the cursor offers these actions.
        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            self.edit(|t, adapter, item| t.copy(adapter, item));
        }

        #[unsafe(method(cut:))]
        fn cut(&self, _sender: Option<&AnyObject>) {
            self.edit(|t, adapter, item| t.cut(adapter, item));
        }

        #[unsafe(method(paste:))]
        fn paste(&self, _sender: Option<&AnyObject>) {
            self.edit(|t, adapter, item| t.paste(adapter, item));
        }

        #[unsafe(method(select:))]
        fn select_word(&self, _sender: Option<&AnyObject>) {
            self.edit(|t, adapter, item| t.select_word(adapter, item));
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            self.edit(|t, adapter, item| t.select_all(adapter, item));
        }

        #[unsafe(method(canPerformAction:withSender:))]
        fn can_perform_action(
            &self,
            action: objc2::runtime::Sel,
            _sender: Option<&AnyObject>,
        ) -> objc2::runtime::Bool {
            objc2::runtime::Bool::new(self.can_perform(action))
        }

        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            let point = touches.anyObject().map(|t| t.locationInView(Some(self)));
            let grabbed = point.filter(|&p| self.on_handle(p)).map(|p| (p, std::time::Instant::now()));
            self.ivars().grabbed.set(grabbed);
            if grabbed.is_none() {
                unsafe { msg_send![super(self), touchesBegan: touches, withEvent: event] }
            }
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            if self.ivars().grabbed.get().is_none() {
                unsafe { msg_send![super(self), touchesMoved: touches, withEvent: event] }
            }
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            match (self.ivars().grabbed.take(), touches.anyObject()) {
                (Some(start), Some(touch)) => self.tapped_cursor(start, touch.locationInView(Some(self))),
                _ => unsafe { msg_send![super(self), touchesEnded: touches, withEvent: event] },
            }
        }

        /// UIKit's own tap recognizer cancels a tap on the cursor rather than ending it.
        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            match (self.ivars().grabbed.take(), touches.anyObject()) {
                (Some(start), Some(touch)) => self.tapped_cursor(start, touch.locationInView(Some(self))),
                _ => unsafe { msg_send![super(self), touchesCancelled: touches, withEvent: event] },
            }
        }

        /// Touches only over the focused text input; the rest go to winit's view below.
        #[unsafe(method(pointInside:withEvent:))]
        fn point_inside(&self, point: CGPoint, _event: Option<&UIEvent>) -> bool {
            // Handles reach past the input, and an empty input is narrower than its box.
            self.focused().is_some_and(|f| {
                let reach = f.window_rect.inflate(HANDLE_REACH, HANDLE_REACH / 2.);
                reach.contains(LogicalPoint::new(point.x as f32, point.y as f32))
            })
        }
    }

    unsafe impl UITextInputTraits for TextInputView {
        #[unsafe(method(keyboardType))]
        fn keyboard_type(&self) -> UIKeyboardType {
            match self.ivars().input_type.get() {
                InputType::Number => UIKeyboardType::NumberPad,
                InputType::Decimal => UIKeyboardType::DecimalPad,
                InputType::Phone => UIKeyboardType::PhonePad,
                InputType::Email => UIKeyboardType::EmailAddress,
                InputType::Url => UIKeyboardType::URL,
                InputType::Search => UIKeyboardType::WebSearch,
                _ => UIKeyboardType::Default,
            }
        }

        #[unsafe(method(returnKeyType))]
        fn return_key_type(&self) -> UIReturnKeyType {
            if self.ivars().input_type.get() == InputType::Search {
                UIReturnKeyType::Search
            } else {
                UIReturnKeyType::Default
            }
        }

        #[unsafe(method(isSecureTextEntry))]
        fn is_secure_text_entry(&self) -> bool {
            self.ivars().input_type.get() == InputType::Password
        }

        /// An inline prediction arrives as marked text, which Slint shows as typed text rather
        /// than as a grey suggestion.
        #[unsafe(method(inlinePredictionType))]
        fn inline_prediction_type(&self) -> UITextInlinePredictionType {
            UITextInlinePredictionType::No
        }

        #[unsafe(method(autocorrectionType))]
        fn autocorrection_type(&self) -> UITextAutocorrectionType {
            if self.plain_text() && self.ivars().hints.borrow().auto_correct {
                UITextAutocorrectionType::Default
            } else {
                UITextAutocorrectionType::No
            }
        }

        #[unsafe(method(spellCheckingType))]
        fn spell_checking_type(&self) -> UITextSpellCheckingType {
            if self.plain_text() && self.ivars().hints.borrow().auto_correct {
                UITextSpellCheckingType::Default
            } else {
                UITextSpellCheckingType::No
            }
        }

        #[unsafe(method(autocapitalizationType))]
        fn autocapitalization_type(&self) -> UITextAutocapitalizationType {
            capitalization(self.plain_text(), &self.ivars().hints.borrow())
        }
    }

    unsafe impl UIKeyInput for TextInputView {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            self.focused().is_some_and(|f| !f.text.is_empty())
        }

        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            let text = text.to_string();
            self.uikit(|| match self.ivars().marked.take() {
                Some((start, end)) => self.replace(start, end, &text),
                None => self.type_text(&text),
            });
        }

        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            self.uikit(|| {
                if let Some((start, end)) = self.ivars().marked.take() {
                    return self.replace(start, end, "");
                }
                self.press(key_codes::Backspace.into());
            });
        }
    }

    unsafe impl UITextInput for TextInputView {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: &UITextRange) -> Option<Retained<NSString>> {
            (|| -> Option<Retained<NSString>> {
            let f = self.focused()?;
            let (start, end) = offsets(range);
            Some(NSString::from_str(&f.text[f.byte(start)..f.byte(end)]))})()
        }

        #[unsafe(method(replaceRange:withText:))]
        fn replace_range(&self, range: &UITextRange, text: &NSString) {
            let (start, end) = offsets(range);
            let text = text.to_string();
            self.uikit(|| {
                self.ivars().marked.set(None);
                self.replace(start, end, &text);
            });
        }

        #[unsafe(method_id(selectedTextRange))]
        fn selected_text_range(&self) -> Option<Retained<UITextRange>> {
            (|| -> Option<Retained<UITextRange>> {
            let f = self.focused()?;
            let (anchor, cursor) = text_input!(f).selection_anchor_and_cursor();
            Some(TextRange::ui(self.mtm(), f.utf16(anchor), f.utf16(cursor)))})()
        }

        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_text_range(&self, range: Option<&UITextRange>) {
            let Some(range) = range else { return };
            let (start, end) = offsets(range);
            // UIKit collapses a selection it is told of to its end; Slint's selection stands.
            if self.ivars().telling.get() {
                return;
            }
            self.uikit(|| self.select(start, end));
            self.hide_uikit_cursor();
        }

        #[unsafe(method_id(markedTextRange))]
        fn marked_text_range(&self) -> Option<Retained<UITextRange>> {
            (|| -> Option<Retained<UITextRange>> {
            let (start, end) = self.ivars().marked.get()?;
            Some(TextRange::ui(self.mtm(), start, end))})()
        }

        #[unsafe(method_id(markedTextStyle))]
        fn marked_text_style(&self) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
            None
        }

        #[unsafe(method(setMarkedTextStyle:))]
        fn set_marked_text_style(&self, _style: Option<&NSDictionary<NSString, AnyObject>>) {}

        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked_text(&self, text: Option<&NSString>, selected: NSRange) {
            let text = text.map(|t| t.to_string()).unwrap_or_default();
            self.uikit(|| {
                let Some(f) = self.focused() else { return };
                let (start, end) = self.ivars().marked.get().unwrap_or_else(|| {
                    let (anchor, cursor) = text_input!(f).selection_anchor_and_cursor();
                    (f.utf16(anchor.min(cursor)), f.utf16(anchor.max(cursor)))
                });
                self.replace(start, end, &text);
                let length = text.encode_utf16().count();
                self.ivars().marked.set((length > 0).then_some((start, start + length)));
                let cursor = start + (selected.location + selected.length).min(length);
                self.select(start + selected.location.min(length), cursor);
            });
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            self.ivars().marked.set(None);
        }

        #[unsafe(method_id(beginningOfDocument))]
        fn beginning_of_document(&self) -> Retained<UITextPosition> {
            Retained::into_super(TextPosition::new(self.mtm(), 0))
        }

        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            let end = self.focused().map_or(0, |f| f.utf16(f.text.len()));
            Retained::into_super(TextPosition::new(self.mtm(), end))
        }

        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range(
            &self,
            from: &UITextPosition,
            to: &UITextPosition,
        ) -> Option<Retained<UITextRange>> {
            Some(TextRange::ui(self.mtm(), offset(from), offset(to)))
        }

        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_from_offset(
            &self,
            position: &UITextPosition,
            by: isize,
        ) -> Option<Retained<UITextPosition>> {
            let end = self.focused().map_or(0, |f| f.utf16(f.text.len())) as isize;
            let moved = offset(position) as isize + by;
            (0..=end)
                .contains(&moved)
                .then(|| Retained::into_super(TextPosition::new(self.mtm(), moved as usize)))
        }

        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_in_direction(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
            by: isize,
        ) -> Option<Retained<UITextPosition>> {
            (|| -> Option<Retained<UITextPosition>> {
            let f = self.focused()?;
            let from = offset(position);
            let to = match direction {
                UITextLayoutDirection::Left => from.saturating_sub(by as usize),
                UITextLayoutDirection::Right => (from + by as usize).min(f.utf16(f.text.len())),
                _ => {
                    // A line up or down: the place under or over the cursor, a line's height away.
                    let caret = f.caret(f.byte(from));
                    let step = caret.height() * by as f32;
                    let y = if direction == UITextLayoutDirection::Up { -step } else { step };
                    f.closest(caret.center() + LogicalVector::new(0., y))
                }
            };
            Some(Retained::into_super(TextPosition::new(self.mtm(), to)))})()
        }

        #[unsafe(method(comparePosition:toPosition:))]
        fn compare_position(&self, a: &UITextPosition, b: &UITextPosition) -> NSComparisonResult {
            match offset(a).cmp(&offset(b)) {
                std::cmp::Ordering::Less => NSComparisonResult::Ascending,
                std::cmp::Ordering::Equal => NSComparisonResult::Same,
                std::cmp::Ordering::Greater => NSComparisonResult::Descending,
            }
        }

        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn offset_between(&self, from: &UITextPosition, to: &UITextPosition) -> isize {
            offset(to) as isize - offset(from) as isize
        }

        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
            self.ivars().input_delegate.borrow().as_ref().and_then(ObjcWeak::load)
        }

        #[unsafe(method(setInputDelegate:))]
        fn set_input_delegate(
            &self,
            delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>,
        ) {
            *self.ivars().input_delegate.borrow_mut() = delegate.map(ObjcWeak::new);
        }

        #[unsafe(method_id(tokenizer))]
        fn tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            let tokenizer = self.ivars().tokenizer.get_or_init(|| unsafe {
                UITextInputStringTokenizer::initWithTextInput(
                    UITextInputStringTokenizer::alloc(self.mtm()),
                    self.as_super().as_super(),
                )
            });
            ProtocolObject::from_retained(tokenizer.clone())
        }

        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn farthest(
            &self,
            range: &UITextRange,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextPosition>> {
            let (start, end) = offsets(range);
            let at = match direction {
                UITextLayoutDirection::Left | UITextLayoutDirection::Up => start,
                _ => end,
            };
            Some(Retained::into_super(TextPosition::new(self.mtm(), at)))
        }

        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn extend(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextRange>> {
            (|| -> Option<Retained<UITextRange>> {
            let f = self.focused()?;
            let at = offset(position);
            let (start, end) = match direction {
                UITextLayoutDirection::Left | UITextLayoutDirection::Up => (0, at),
                _ => (at, f.utf16(f.text.len())),
            };
            Some(TextRange::ui(self.mtm(), start, end))})()
        }

        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn base_writing_direction(
            &self,
            _position: &UITextPosition,
            _direction: UITextStorageDirection,
        ) -> NSWritingDirection {
            NSWritingDirection::Natural
        }

        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_base_writing_direction(&self, _direction: NSWritingDirection, _range: &UITextRange) {
        }

        #[unsafe(method(firstRectForRange:))]
        fn first_rect(&self, range: &UITextRange) -> CGRect {
            self.rects(range).first().map_or(CGRect::ZERO, |r| r.rect())
        }

        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect(&self, position: &UITextPosition) -> CGRect {
            let Some(f) = self.focused() else { return CGRect::ZERO };
            to_cg(f.caret(f.byte(offset(position))))
        }

        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects(&self, range: &UITextRange) -> Retained<NSArray<UITextSelectionRect>> {
            let rects: Vec<_> =
                self.rects(range);
            NSArray::from_retained_slice(&rects)
        }

        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest_position(&self, point: CGPoint) -> Option<Retained<UITextPosition>> {
            (|| -> Option<Retained<UITextPosition>> {
            let f = self.focused()?;
            let at = f.closest(LogicalPoint::new(point.x as f32, point.y as f32));
            Some(Retained::into_super(TextPosition::new(self.mtm(), at)))})()
        }

        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_position_within(
            &self,
            point: CGPoint,
            range: &UITextRange,
        ) -> Option<Retained<UITextPosition>> {
            (|| -> Option<Retained<UITextPosition>> {
            let f = self.focused()?;
            let (start, end) = offsets(range);
            let at = f.closest(LogicalPoint::new(point.x as f32, point.y as f32));
            Some(Retained::into_super(TextPosition::new(self.mtm(), at.clamp(start, end))))})()
        }

        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_range_at(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
            (|| -> Option<Retained<UITextRange>> {
            let f = self.focused()?;
            let at = f.closest(LogicalPoint::new(point.x as f32, point.y as f32));
            let end = f.utf16(f.text.len());
            Some(TextRange::ui(self.mtm(), at, (at + 1).min(end)))})()
        }
    }
);

/// The UTF-16 offset of a position this view gave UIKit; UIKit makes none of its own.
fn offset(position: &UITextPosition) -> usize {
    let object: &AnyObject = position.as_ref();
    object.downcast_ref::<TextPosition>().map_or(0, |p| p.ivars().get())
}

fn offsets(range: &UITextRange) -> (usize, usize) {
    let object: &AnyObject = range.as_ref();
    object.downcast_ref::<TextRange>().map_or((0, 0), |r| *r.ivars())
}

/// UIKit's capitalization for a text input; only plain text is capitalized, as its hints ask.
fn capitalization(plain_text: bool, hints: &InputMethodHints) -> UITextAutocapitalizationType {
    match hints.capitalization {
        _ if !plain_text => UITextAutocapitalizationType::None,
        CapitalizationMode::Sentences => UITextAutocapitalizationType::Sentences,
        CapitalizationMode::Words => UITextAutocapitalizationType::Words,
        CapitalizationMode::Characters => UITextAutocapitalizationType::AllCharacters,
        _ => UITextAutocapitalizationType::None,
    }
}

/// UIKit counts UTF-16 units; Slint counts UTF-8 bytes. An offset inside a character moves to
/// the character's end.
fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units >= utf16 {
            return byte;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// See `byte_offset`; a byte inside a character moves to the character's start.
fn utf16_offset(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while !text.is_char_boundary(byte) {
        byte -= 1;
    }
    text[..byte].encode_utf16().count()
}

fn to_cg(rect: LogicalRect) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.origin.x as f64, rect.origin.y as f64),
        CGSize::new(rect.size.width as f64, rect.size.height as f64),
    )
}

/// The focused `TextInput` at one moment: its text, and where it lies in the window.
struct Focused {
    adapter: Rc<dyn WindowAdapter>,
    item: ItemRc,
    text: i_slint_core::SharedString,
    /// The text input's top left corner in the window, which this view covers.
    origin: LogicalVector,
    window_rect: LogicalRect,
}

impl Focused {
    fn byte(&self, utf16: usize) -> usize {
        byte_offset(&self.text, utf16)
    }

    fn utf16(&self, byte: usize) -> usize {
        utf16_offset(&self.text, byte)
    }

    /// The cursor's rectangle before `byte`, in this view's (the window's) coordinates.
    fn caret(&self, byte: usize) -> LogicalRect {
        let local = self.adapter.renderer().text_input_cursor_rect_for_byte_offset(
            text_input!(self),
            &self.item,
            byte,
            TextCursorAffinity::default(),
        );
        LogicalRect::new(
            local.origin + self.origin,
            LogicalSize::new(local.size.width.max(2.), local.size.height),
        )
    }

    /// The UTF-16 offset nearest to a point in this view's (the window's) coordinates.
    fn closest(&self, point: LogicalPoint) -> usize {
        let (byte, _) = text_input!(self).byte_offset_for_position(
            point - self.origin,
            &self.adapter,
            &self.item,
        );
        self.utf16(byte)
    }
}

impl TextInputView {
    pub(crate) fn new(mtm: MainThreadMarker, adapter: Weak<WinitWindowAdapter>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TextInputViewIvars {
            adapter,
            input_delegate: RefCell::new(None),
            marked: Cell::new(None),
            in_uikit: Cell::new(false),
            grabbed: Cell::new(None),
            menu: OnceCell::new(),
            input_type: Cell::new(InputType::Text),
            hints: RefCell::default(),
            tokenizer: OnceCell::new(),
            told_text: RefCell::default(),
            telling: Cell::new(false),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let interaction =
            UITextInteraction::textInteractionForMode(UITextInteractionMode::Editable, mtm);
        unsafe { interaction.setTextInput(Some(this.as_super().as_super())) };
        this.addInteraction(ProtocolObject::from_ref(&*interaction));
        this
    }

    /// A text input took the focus: this view covers `view`, takes the keyboard and follows it.
    pub(crate) fn enable(&self, view: &UIView, input_type: InputType, hints: &InputMethodHints) {
        if self.superview().as_deref() != Some(view) {
            view.addSubview(self);
        }
        self.setFrame(view.bounds());
        self.set_input_type(input_type, hints);
        if !self.isFirstResponder() {
            self.becomeFirstResponder();
        }
        self.ivars().told_text.take();
        self.changed();
    }

    pub(crate) fn disable(&self) {
        self.ivars().marked.set(None);
        let below = self.superview();
        self.resignFirstResponder();
        self.removeFromSuperview();
        // UIKit hands the keyboard on to the view below, winit's own, which takes keys too.
        if let Some(below) = below.filter(|below| below.isFirstResponder()) {
            below.resignFirstResponder();
        }
    }

    /// The focused text input changed: UIKit is told, unless UIKit made the change itself.
    pub(crate) fn update(&self, view: &UIView, input_type: InputType, hints: &InputMethodHints) {
        self.setFrame(view.bounds());
        self.set_input_type(input_type, hints);
        if !self.ivars().in_uikit.get() {
            self.ivars().marked.set(None);
            // Slint is running its change handlers here, and UIKit may answer by typing the keys it
            // holds back, which would run them again from within: told once they are done.
            self.later(Self::changed);
        } else {
            *self.ivars().told_text.borrow_mut() = self.focused().map(|f| f.text);
            self.hide_uikit_cursor();
        }
    }

    fn set_input_type(&self, input_type: InputType, hints: &InputMethodHints) {
        let new_type = self.ivars().input_type.replace(input_type) != input_type;
        let new_hints = self.ivars().hints.replace(hints.clone()) != *hints;
        if (new_type || new_hints) && self.isFirstResponder() {
            // As in `update`: UIKit may type from within.
            self.later(|this| this.reloadInputViews());
        }
    }

    fn changed(&self) {
        self.hide_uikit_cursor();
        let Some(delegate) = self.ivars().input_delegate.borrow().as_ref().and_then(ObjcWeak::load)
        else {
            return;
        };
        let this: &ProtocolObject<dyn UITextInput> = ProtocolObject::from_ref(self);
        let text = self.focused().map(|f| f.text);
        // UIKit puts its own selection back on a text change, so a moved selection alone is
        // told as a selection change.
        if *self.ivars().told_text.borrow() != text {
            *self.ivars().told_text.borrow_mut() = text;
            delegate.textWillChange(Some(this));
            delegate.textDidChange(Some(this));
        }
        self.ivars().telling.set(true);
        delegate.selectionWillChange(Some(this));
        delegate.selectionDidChange(Some(this));
        self.ivars().telling.set(false);
    }

    /// UIKit draws its handles, menu and magnifier; Slint keeps drawing the cursor and selection.
    /// UIKit shows its cursor again after a change of its own, so it is hidden once more after it.
    fn hide_uikit_cursor(&self) {
        self.hide_uikit_cursor_now();
        self.later(Self::hide_uikit_cursor_now);
    }

    /// Runs `f` once the event UIKit is handling is done.
    fn later(&self, f: fn(&Self)) {
        let this = objc2::rc::Weak::new(self);
        let block = block2::RcBlock::new(move || {
            if let Some(this) = this.load() {
                f(&this);
            }
        });
        // SAFETY: the block runs once on the main queue and holds only a weak reference.
        unsafe { objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }

    fn hide_uikit_cursor_now(&self) {
        if !objc2::available!(ios = 17.0) {
            return;
        }
        let clear = objc2_ui_kit::UIColor::clearColor();
        for interaction in self.interactions() {
            let object: &AnyObject = interaction.as_ref();
            if let Some(display) = object.downcast_ref::<UITextSelectionDisplayInteraction>() {
                // UIKit shows a hidden cursor again as it blinks; a clear one stays unseen.
                // SAFETY: a plain property write on the main thread.
                unsafe { display.cursorView().setTintColor(Some(&clear)) };
                display.highlightView().setHidden(true);
            }
        }
    }

    /// A touch that began on a handle or the cursor ended; if it was a tap on the cursor, shows
    /// the edit menu there, as a native text field does.
    fn tapped_cursor(&self, (start, at): (CGPoint, std::time::Instant), end: CGPoint) {
        const SLOP: f64 = 10.;
        const TAP: std::time::Duration = std::time::Duration::from_millis(350);
        let Some(f) = self.focused() else { return };
        let (anchor, cursor) = text_input!(f).selection_anchor_and_cursor();
        let moved = (start.x - end.x).abs() > SLOP || (start.y - end.y).abs() > SLOP;
        if anchor != cursor || moved || at.elapsed() > TAP {
            return;
        }
        let menu = self.ivars().menu.get_or_init(|| {
            let menu = UIEditMenuInteraction::initWithDelegate(
                UIEditMenuInteraction::alloc(self.mtm()),
                None,
            );
            self.addInteraction(ProtocolObject::from_ref(&*menu));
            menu
        });
        let configuration = unsafe {
            UIEditMenuConfiguration::configurationWithIdentifier_sourcePoint(None, end, self.mtm())
        };
        menu.presentEditMenuWithConfiguration(&configuration);
    }

    /// Whether a touch at `point` grabs one of UIKit's handles or its cursor, which UIKit alone
    /// drags; any other touch also reaches Slint, which places the cursor and scrolls.
    fn on_handle(&self, point: CGPoint) -> bool {
        let Some(f) = self.focused() else { return false };
        let (anchor, cursor) = text_input!(f).selection_anchor_and_cursor();
        let point = LogicalPoint::new(point.x as f32, point.y as f32);
        [anchor, cursor].into_iter().any(|byte| {
            let caret = f.caret(byte).inflate(HANDLE_REACH, HANDLE_REACH / 2.);
            caret.contains(point)
        })
    }

    fn plain_text(&self) -> bool {
        matches!(self.ivars().input_type.get(), InputType::Text | InputType::Search)
    }

    fn focused(&self) -> Option<Focused> {
        let adapter = self.ivars().adapter.upgrade()?;
        let item = WindowInner::from_pub(adapter.window()).focus_item.borrow().upgrade()?;
        let text = item.downcast::<TextInput>()?.as_pin_ref().text();
        let origin = item.map_to_window(item.geometry().origin).to_vector();
        let window_rect = LogicalRect::new(origin.to_point(), item.geometry().size);
        Some(Focused { adapter: adapter as Rc<dyn WindowAdapter>, item, text, origin, window_rect })
    }

    /// Runs a change UIKit asked for, during which Slint's echo of it is not sent back.
    fn uikit(&self, change: impl FnOnce()) {
        let was = self.ivars().in_uikit.replace(true);
        change();
        self.ivars().in_uikit.set(was);
    }

    fn can_perform(&self, action: objc2::runtime::Sel) -> bool {
        let Some(f) = self.focused() else { return false };
        let selected = text_input!(f).has_selection();
        let password = text_input!(f).is_password();
        match action.name().to_bytes() {
            b"copy:" | b"cut:" => selected && !password,
            // SAFETY: a property read of the general pasteboard, on the main thread.
            b"paste:" => unsafe { objc2_ui_kit::UIPasteboard::generalPasteboard().hasStrings() },
            b"select:" => !selected && !f.text.is_empty(),
            b"selectAll:" => f.utf16(f.text.len()) > 0,
            _ => false,
        }
    }

    /// Runs one of Slint's own edits on the focused text input: the menu's actions.
    fn edit(
        &self,
        action: impl FnOnce(std::pin::Pin<&TextInput>, &Rc<dyn WindowAdapter>, &ItemRc),
    ) {
        let Some(f) = self.focused() else { return };
        action(text_input!(f), &f.adapter, &f.item);
    }

    fn select(&self, anchor: usize, cursor: usize) {
        let Some(f) = self.focused() else { return };
        text_input!(f).set_selection_offsets(
            &f.adapter,
            &f.item,
            f.byte(anchor) as i32,
            f.byte(cursor) as i32,
        );
    }

    /// Puts `text` in place of the UTF-16 range, as typing over a selection does.
    fn replace(&self, start: usize, end: usize, text: &str) {
        self.select(start, end);
        if text.is_empty() {
            if start != end {
                self.press(key_codes::Backspace.into());
            }
        } else {
            self.commit(text);
        }
    }

    /// Text typed: a line break presses Return, as a toolkit's accept or new line needs.
    fn type_text(&self, text: &str) {
        if text == "\n" {
            self.press(key_codes::Return.into());
        } else {
            self.commit(text);
        }
    }

    fn commit(&self, text: &str) {
        let Some(adapter) = self.ivars().adapter.upgrade() else { return };
        let mut event =
            InternalKeyEvent { event_type: KeyEventType::CommitComposition, ..Default::default() };
        event.key_event.text = text.into();
        adapter.window().dispatch_event(WindowEvent::internal(event));
    }

    fn press(&self, text: i_slint_core::SharedString) {
        let Some(adapter) = self.ivars().adapter.upgrade() else { return };
        let window = adapter.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }

    /// A selection's rectangles, one a line, in this view's (the window's) coordinates.
    fn rects(&self, range: &UITextRange) -> Vec<Retained<UITextSelectionRect>> {
        let Some(f) = self.focused() else { return Vec::new() };
        let (start, end) = offsets(range);
        let (first, last) = (f.caret(f.byte(start)), f.caret(f.byte(end)));
        let mtm = self.mtm();
        let rect = |rect: LogicalRect, contains_start, contains_end, right_to_left| {
            SelectionRect::ui(
                mtm,
                SelectionRectIvars {
                    rect: to_cg(rect),
                    contains_start,
                    contains_end,
                    right_to_left,
                },
            )
        };
        let one_line = (first.min_y() - last.min_y()).abs() < first.height() / 2.;
        if one_line {
            let right_to_left = last.min_x() < first.min_x();
            let (left, right) = (first.min_x().min(last.min_x()), first.min_x().max(last.min_x()));
            let line = LogicalRect::new(
                LogicalPoint::new(left, first.min_y()),
                LogicalSize::new(right - left, first.height()),
            );
            return vec![rect(line, true, true, right_to_left)];
        }
        // Over several lines: the first from the start to the box's edge, the lines between whole,
        // the last from the edge to the end. Which edge is the paragraph's direction's.
        let (left, right) = (f.window_rect.min_x(), f.window_rect.max_x());
        let right_to_left = text_input!(f).selection_anchor_and_cursor() != (0, 0)
            && first.min_x() > (left + right) / 2.
            && last.min_x() < first.min_x();
        let row = |from: f32, to: f32, y: f32, height: f32| {
            LogicalRect::new(
                LogicalPoint::new(from.min(to), y),
                LogicalSize::new((to - from).abs(), height),
            )
        };
        let mut rects = vec![rect(
            row(
                first.min_x(),
                if right_to_left { left } else { right },
                first.min_y(),
                first.height(),
            ),
            true,
            false,
            right_to_left,
        )];
        if last.min_y() > first.max_y() + 0.5 {
            rects.push(rect(
                row(left, right, first.max_y(), last.min_y() - first.max_y()),
                false,
                false,
                right_to_left,
            ));
        }
        rects.push(rect(
            row(
                if right_to_left { right } else { left },
                last.min_x(),
                last.min_y(),
                last.height(),
            ),
            false,
            true,
            right_to_left,
        ));
        rects
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CapitalizationMode, InputMethodHints, UITextAutocapitalizationType, byte_offset,
        capitalization, utf16_offset,
    };

    #[test]
    fn capitalization_follows_the_hints_for_plain_text_only() {
        let hints = |mode| {
            let mut hints = InputMethodHints::default();
            hints.capitalization = mode;
            hints
        };
        assert_eq!(
            capitalization(true, &hints(CapitalizationMode::None)),
            UITextAutocapitalizationType::None
        );
        assert_eq!(
            capitalization(true, &hints(CapitalizationMode::Words)),
            UITextAutocapitalizationType::Words
        );
        assert_eq!(
            capitalization(true, &InputMethodHints::default()),
            UITextAutocapitalizationType::Sentences
        );
        assert_eq!(
            capitalization(false, &hints(CapitalizationMode::Characters)),
            UITextAutocapitalizationType::None
        );
    }

    #[test]
    fn utf16_offsets_map_to_utf8_bytes_and_back() {
        // Arabic letters are two bytes and one unit; an emoji is four bytes and two units.
        let text = "aقلم😀b";
        let pairs = [(0, 0), (1, 1), (2, 3), (4, 7), (6, 11), (7, 12)];
        for (utf16, byte) in pairs {
            assert_eq!(byte_offset(text, utf16), byte, "byte of unit {utf16}");
            assert_eq!(utf16_offset(text, byte), utf16, "unit of byte {byte}");
        }
        assert_eq!(byte_offset(text, 5), 11, "half an emoji moves past it");
        assert_eq!(utf16_offset(text, 9), 4, "inside an emoji moves before it");
        assert_eq!(byte_offset(text, 99), text.len());
        assert_eq!(utf16_offset(text, 99), 7);
    }
}
