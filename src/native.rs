// Copyright © The Daybrite Project
// SPDX-License-Identifier: GPL-2.0-or-later
//! Per-platform touches Day's portable pieces leave to the app (https://daybrite.dev/docs/reference/tweaks):
//! the address field's appearance, click modifiers and the Android library sheet's layout.

use day::prelude::*;

/// Day's tap and list-activation callbacks do not carry mouse modifiers. Read
/// only the click being dispatched, so keyboard and scripted activations are plain.
#[cfg(feature = "appkit")]
fn click_modifiers() -> usize {
    use objc2::{class, msg_send, runtime::AnyObject};
    // SAFETY: the AppKit action runs on the main thread. Both objects are
    // borrowed only for this call. NSEventType and modifierFlags are NSUInteger.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = msg_send![app, currentEvent];
        if !event.is_null() {
            let kind: usize = msg_send![event, type];
            if matches!(kind, 1 | 2) {
                // leftMouseDown / leftMouseUp
                return msg_send![event, modifierFlags];
            }
        }
    }
    0
}

#[cfg(not(feature = "appkit"))]
fn click_modifiers() -> usize {
    0
}

pub fn click_destination() -> crate::browser::Destination {
    use crate::browser::Destination;
    const COMMAND: usize = 1 << 20;
    const SHIFT: usize = 1 << 17;
    let flags = click_modifiers();
    if flags & COMMAND == 0 {
        Destination::Current
    } else if flags & SHIFT == 0 {
        Destination::Background
    } else {
        Destination::Foreground
    }
}

pub fn option_click() -> bool {
    const OPTION: usize = 1 << 19;
    click_modifiers() & OPTION != 0
}

/// A Day 0.8.1 Android sheet can finish its first layout with a child still marked
/// for layout and its parent clear. RecyclerView updates then stop at that child,
/// leaving populated history and bookmark lists blank.
#[cfg(feature = "material")]
pub fn settle_library_sheet(node: day::RNode) {
    // Android delivers the frame callback before layout. Post once to run after it.
    day::frame::request(move |_| {
        day::reactive::on_main(move || {
            day_toolkit_material::ext::with_native(node, |view, _, env| {
                day_toolkit_material::java_in(env, |env| forward_layout_request(env, view));
            });
        });
    })
    .in_scope();
}

#[cfg(feature = "material")]
fn forward_layout_request(
    env: &mut jni::Env,
    view: &jni::objects::JObject,
) -> jni::errors::Result<()> {
    use jni::{jni_sig, jni_str};

    let mut child = env.new_local_ref(view)?;
    let parent_sig = jni_sig!("()Landroid/view/ViewParent;");
    let requested = jni_str!("isLayoutRequested");
    let flag = jni_sig!("()Z");
    loop {
        let parent = env
            .call_method(&child, jni_str!("getParent"), &parent_sig, &[])?
            .l()?;
        if parent.is_null() || !env.is_instance_of(&parent, jni_str!("android/view/View"))? {
            break;
        }
        if env.call_method(&child, requested, &flag, &[])?.z()?
            && !env.call_method(&parent, requested, &flag, &[])?.z()?
        {
            env.call_method(&child, jni_str!("requestLayout"), jni_sig!("()V"), &[])?;
        }
        child = parent;
    }
    Ok(())
}

/// Native look adjustments for the address bar's text field.
pub trait AddressFieldLook: Decorate + Sized {
    /// Draw the field without its own bezel, border or background, leaving the caret and text.
    fn frameless(self) -> Decorated<Self> {
        #[cfg(feature = "appkit")]
        {
            use day_toolkit_appkit::ext::appkit;
            self.tweak(appkit(|view, _class, _mtm| {
                use objc2::runtime::{AnyObject, Sel};
                use objc2::{msg_send, sel};
                let obj: &AnyObject = view;
                let responds = |s: Sel| -> bool {
                    // SAFETY: `respondsToSelector:` is defined on every NSObject.
                    unsafe { msg_send![obj, respondsToSelector: s] }
                };
                if responds(sel!(setBezeled:)) {
                    // SAFETY: the view answers these NSTextField setters (checked above); each
                    // takes a BOOL, and the view is used on the main thread the tweak runs on.
                    unsafe {
                        let _: () = msg_send![obj, setBezeled: false];
                        let _: () = msg_send![obj, setBordered: false];
                        let _: () = msg_send![obj, setDrawsBackground: false];
                        // NSFocusRingTypeNone: the bar around the field shows focus instead.
                        let _: () = msg_send![obj, setFocusRingType: 1isize];
                    }
                }
            }))
        }
        #[cfg(feature = "uikit")]
        {
            use day_toolkit_uikit::ext::uikit;
            self.tweak(uikit(|view, _class, _mtm| {
                use objc2::runtime::AnyObject;
                use objc2::{msg_send, sel};
                let obj: &AnyObject = view;
                // SAFETY: `respondsToSelector:` is defined on every NSObject.
                let field: bool =
                    unsafe { msg_send![obj, respondsToSelector: sel!(setBorderStyle:)] };
                if field {
                    // SAFETY: a UITextField (checked above); UITextBorderStyleNone is 0, and the
                    // background color may be nil. Main thread: tweaks run at mount.
                    unsafe {
                        let _: () = msg_send![obj, setBorderStyle: 0isize];
                        let nil: *const AnyObject = std::ptr::null();
                        let _: () = msg_send![obj, setBackgroundColor: nil];
                    }
                }
            }))
        }
        #[cfg(feature = "gtk")]
        {
            use day_toolkit_gtk::ext::gtk;
            self.tweak(gtk(|widget, _class| {
                use gtk4::prelude::ObjectExt;
                if widget.has_property("has-frame") {
                    widget.set_property("has-frame", false);
                }
            }))
        }
        #[cfg(feature = "material")]
        {
            use day_toolkit_material::ext::android;
            self.tweak(android(|view, class, env| {
                if !class.ends_with("TextInputLayout") {
                    return;
                }
                let _ = (|| -> jni::errors::Result<()> {
                    // No outline and no floating label: the bar around the field is the shape,
                    // and with the label off Material shows the placeholder inside the field.
                    let hint = env
                        .call_method(
                            view,
                            jni::jni_str!("getHint"),
                            jni::jni_sig!("()Ljava/lang/CharSequence;"),
                            &[],
                        )?
                        .l()?;
                    env.call_method(
                        view,
                        jni::jni_str!("setBoxBackgroundMode"),
                        jni::jni_sig!("(I)V"),
                        &[jni::JValue::Int(0)],
                    )?;
                    env.call_method(
                        view,
                        jni::jni_str!("setHintEnabled"),
                        jni::jni_sig!("(Z)V"),
                        &[jni::JValue::Bool(false)],
                    )?;
                    env.call_method(
                        view,
                        jni::jni_str!("setHint"),
                        jni::jni_sig!("(Ljava/lang/CharSequence;)V"),
                        &[jni::JValue::Object(&hint)],
                    )?;
                    let edit = env
                        .call_method(
                            view,
                            jni::jni_str!("getEditText"),
                            jni::jni_sig!("()Landroid/widget/EditText;"),
                            &[],
                        )?
                        .l()?;
                    if !edit.is_null() {
                        env.call_method(
                            &edit,
                            jni::jni_str!("setBackgroundColor"),
                            jni::jni_sig!("(I)V"),
                            &[jni::JValue::Int(0)],
                        )?;
                        env.call_method(
                            &edit,
                            jni::jni_str!("setPadding"),
                            jni::jni_sig!("(IIII)V"),
                            &[
                                jni::JValue::Int(0),
                                jni::JValue::Int(0),
                                jni::JValue::Int(0),
                                jni::JValue::Int(0),
                            ],
                        )?;
                    }
                    Ok(())
                })();
            }))
        }
        #[cfg(not(any(
            feature = "appkit",
            feature = "uikit",
            feature = "gtk",
            feature = "material"
        )))]
        {
            self.tweak(|_| {})
        }
    }
}

impl<P: Decorate> AddressFieldLook for P {}

/// A button's frame sets its hit area. AppKit sizes an SF Symbol separately,
/// using the control's small default font unless it has a symbol configuration.
/// Set this on the button so a reactive replacement image inherits it too.
#[cfg(feature = "appkit")]
pub fn toolbar_symbol(points: f64) -> impl FnOnce(day::RNode) {
    use day_toolkit_appkit::ext::appkit;
    use objc2::{class, msg_send, runtime::AnyObject, sel};

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {
        static NSFontWeightMedium: f64;
    }
    appkit(move |view, _, _| {
        let button: &AnyObject = view;
        // SAFETY: AppKit supplies a live view on the main thread. Check the
        // control API before applying the borrowed, autoreleased configuration.
        unsafe {
            let accepts: bool =
                msg_send![button, respondsToSelector: sel!(setSymbolConfiguration:)];
            if accepts {
                let config: *mut AnyObject = msg_send![class!(NSImageSymbolConfiguration),
                    configurationWithPointSize: points, weight: NSFontWeightMedium];
                let _: () = msg_send![button, setSymbolConfiguration: config];
                let tint: *mut AnyObject = msg_send![class!(NSColor), controlTextColor];
                let _: () = msg_send![button, setContentTintColor: tint];
            }
        }
    })
}
