// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore Subview Superview
use std::cell::{OnceCell, RefCell};

use block2::RcBlock;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message as _, define_class, msg_send,
    rc::Retained,
};
use objc2_foundation::{
    NSDefaultRunLoopMode, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRunLoop, NSSize,
};
use objc2_quartz_core::{CADisplayLink, CATransaction};
use objc2_ui_kit::{UIView, UIViewAnimating as _, UIViewAnimationCurve, UIViewPropertyAnimator};

struct DisplayLinkTargetIvars {
    view: Retained<UIView>,
    callback: Box<dyn Fn(NSRect)>,
    animator: RefCell<Option<Retained<UIViewPropertyAnimator>>>,
    display_link: OnceCell<Retained<CADisplayLink>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = DisplayLinkTargetIvars]
    struct DisplayLinkTarget;

    unsafe impl NSObjectProtocol for DisplayLinkTarget {}

    impl DisplayLinkTarget {
        #[unsafe(method(tick:))]
        fn tick(&self, display_link: &CADisplayLink) {
            let this = self.ivars();
            let moving = this.animator.borrow().as_ref().is_some_and(|animator| animator.isRunning());
            if !moving {
                display_link.setPaused(true);
                this.animator.take();
                // What shows may still be a frame behind, and no other frame is asked for.
                (this.callback)(this.view.frame());
            } else if let Some(layer) = unsafe { this.view.layer().presentationLayer() } {
                (this.callback)(layer.frame());
            }
        }
    }
);

impl DisplayLinkTarget {
    fn new(
        mtm: MainThreadMarker,
        view: Retained<UIView>,
        callback: impl Fn(NSRect) + 'static,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DisplayLinkTargetIvars {
            view,
            callback: Box::new(callback),
            animator: Default::default(),
            display_link: OnceCell::new(),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn set_display_link(&self, display_link: Retained<CADisplayLink>) {
        self.ivars().display_link.set(display_link).unwrap();
    }

    fn stop(&self) {
        let ivars = self.ivars();
        ivars.display_link.get().unwrap().setPaused(true);
        if let Some(animator) = ivars.animator.borrow_mut().take() {
            animator.stopAnimation(true);
        }
    }

    fn start(&self, animator: Retained<UIViewPropertyAnimator>) {
        let ivars = self.ivars();
        animator.startAnimation();
        if let Some(old_animator) = ivars.animator.borrow_mut().replace(animator) {
            old_animator.stopAnimation(true);
        }
        ivars.display_link.get().unwrap().setPaused(false);
    }
}

/// A helper to sample keyboard animation curves.
/// Since the iOS keyboard animation is not directly accessible, we create a hidden UIView
/// and animate its frame using the same parameters as the keyboard animation.
/// The animation curve used by iOS is private and not documented, but using UIViewPropertyAnimator
/// with the same duration and curve produces identical results.
pub(crate) struct KeyboardCurveSampler {
    view: Retained<UIView>,
    target: Retained<DisplayLinkTarget>,
    mtm: MainThreadMarker,
}

impl KeyboardCurveSampler {
    pub(crate) fn new(content_view: &UIView, sampler: impl Fn(NSRect) + 'static) -> Self {
        let mtm = MainThreadMarker::new().expect("Must be created on main thread");
        let view = UIView::new(mtm);
        content_view.addSubview(&view);

        // The window is told only the part of the keyboard over it, so a keyboard that slid off
        // the bottom leaves a size of zero rather than its full height below the window.
        let window_view = content_view.retain();
        let target = DisplayLinkTarget::new(mtm, view.clone(), move |frame| {
            sampler(over(frame, window_view.bounds()))
        });
        let display_link =
            unsafe { CADisplayLink::displayLinkWithTarget_selector(&target, objc2::sel!(tick:)) };

        unsafe {
            display_link.addToRunLoop_forMode(&NSRunLoop::currentRunLoop(), NSDefaultRunLoopMode);
        }

        display_link.setPaused(true);
        target.set_display_link(display_link);

        Self { view, target, mtm }
    }

    pub(crate) fn start(
        &self,
        duration: f64,
        curve: UIViewAnimationCurve,
        begin: NSRect,
        end: NSRect,
    ) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.target.stop();
        self.view.setFrame(begin);
        CATransaction::commit();

        let view = self.view.clone();
        let animations = RcBlock::new(move || {
            view.setFrame(end);
        });

        let animator = UIViewPropertyAnimator::initWithDuration_curve_animations(
            UIViewPropertyAnimator::alloc(self.mtm),
            duration, // duration is already in seconds
            curve,
            Some(&animations),
        );

        self.target.start(animator);
    }
}

/// The part of the keyboard's `frame` that covers `bounds`, full width, from the higher of the two
/// tops to the lower of the two bottoms; of no height once the keyboard is out of the bounds.
fn over(frame: NSRect, bounds: NSRect) -> NSRect {
    let top = frame.origin.y.max(bounds.origin.y);
    let bottom = (frame.origin.y + frame.size.height).min(bounds.origin.y + bounds.size.height);
    let top = top.min(bounds.origin.y + bounds.size.height);
    NSRect::new(
        NSPoint::new(frame.origin.x, top),
        NSSize::new(frame.size.width, (bottom - top).max(0.)),
    )
}

impl Drop for DisplayLinkTargetIvars {
    fn drop(&mut self) {
        if let Some(display_link) = self.display_link.get() {
            display_link.invalidate();
        }
        if let Some(animator) = self.animator.borrow_mut().take() {
            animator.stopAnimation(true);
        }
        self.view.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(y: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(0., y), NSSize::new(402., height))
    }

    #[test]
    fn a_keyboard_off_the_window_covers_none_of_it() {
        let window = rect(0., 874.);
        // Up: all of it is over the window.
        assert_eq!(over(rect(538., 336.), window), rect(538., 336.));
        // Halfway down: only the part still over the window.
        assert_eq!(over(rect(706., 336.), window), rect(706., 168.));
        // Gone below the bottom, as UIKit says of a hidden keyboard: none of it.
        assert_eq!(over(rect(874., 336.), window), rect(874., 0.));
        assert_eq!(over(rect(1000., 336.), window), rect(874., 0.));
    }
    /// The slide ends between two frames, or while the system covers the window: what the view
    /// shows then is where it was before.
    #[test]
    fn a_keyboard_that_stopped_is_told_where_it_ended() {
        // SAFETY: the view is in no window, and no other thread is given it.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let view = UIView::new(mtm);
        let told = std::rc::Rc::new(RefCell::new(Vec::new()));
        let tell = told.clone();
        let target =
            DisplayLinkTarget::new(mtm, view.clone(), move |frame| tell.borrow_mut().push(frame));
        let link =
            unsafe { CADisplayLink::displayLinkWithTarget_selector(&target, objc2::sel!(tick:)) };
        target.set_display_link(link.clone());
        view.setFrame(rect(874., 336.));
        let stopped = UIViewPropertyAnimator::new(mtm);
        *target.ivars().animator.borrow_mut() = Some(stopped);
        let _: () = unsafe { msg_send![&target, tick: &*link] };
        assert_eq!(told.borrow().last(), Some(&rect(874., 336.)));
        assert!(link.isPaused());
    }
}
