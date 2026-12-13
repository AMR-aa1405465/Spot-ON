use crate::{Effect, Point, Rect, Settings};
use core_foundation::{
    base::{CFType, TCFType},
    dictionary::CFDictionary,
    number::CFNumber,
    runloop::{kCFRunLoopCommonModes, CFRunLoop, CFRunLoopSource},
    string::CFString,
};
use core_graphics::window::{
    copy_window_info, kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly,
};
use core_graphics::{
    base::kCGImageAlphaPremultipliedLast,
    color_space::CGColorSpace,
    context::CGContext,
    event::{CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType},
    geometry::{CGPoint, CGRect, CGSize},
};
use foreign_types::ForeignType;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSColor, NSEvent, NSImage, NSImageScaling, NSImageView,
    NSScreen, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowCollectionBehavior, NSWindowSharingType,
    NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString, NSUserDefaults};
use std::{cell::RefCell, rc::Rc};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGEventSourceCounterForEventType(state: i32, event_type: u32) -> u32;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

pub fn mouse() -> Point {
    let location = NSEvent::mouseLocation();
    Point {
        x: location.x,
        y: location.y,
    }
}

pub fn key_down(code: u16) -> bool {
    // Combined session state includes keys delivered to other applications.
    unsafe { CGEventSourceKeyState(0, code) }
}

const CLICK_EVENTS: [CGEventType; 3] = [
    CGEventType::LeftMouseDown,
    CGEventType::RightMouseDown,
    CGEventType::OtherMouseDown,
];

#[derive(PartialEq, Eq)]
struct MouseState {
    counts: [[u32; 3]; 2],
    buttons: usize,
}

impl MouseState {
    fn read() -> Self {
        Self {
            // Compare both the session and the hardware event sources.
            counts: [0, 1].map(|source| {
                CLICK_EVENTS
                    .map(|event| unsafe { CGEventSourceCounterForEventType(source, event as u32) })
            }),
            buttons: NSEvent::pressedMouseButtons(),
        }
    }

    fn new_press_since(&self, previous: &Self) -> bool {
        self.counts != previous.counts || self.buttons & !previous.buttons != 0
    }
}

struct MousePress {
    point: Point,
    on_controls: bool,
}

fn should_pause_for_click(
    hole: Rect,
    presses: &[MousePress],
    fallback: impl FnOnce() -> Option<MousePress>,
) -> bool {
    let outside = |press: &MousePress| !press.on_controls && !hole.contains(press.point);
    if presses.is_empty() {
        fallback().as_ref().is_some_and(outside)
    } else {
        presses.iter().any(outside)
    }
}

pub struct ClickMonitor {
    listener: Option<(CGEventTap<'static>, CFRunLoopSource)>,
    presses: Rc<RefCell<Vec<MousePress>>>,
    mouse_state: MouseState,
}

impl ClickMonitor {
    pub fn new() -> Self {
        let presses = Rc::new(RefCell::new(Vec::new()));
        let received = presses.clone();
        let listener = CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            CLICK_EVENTS.to_vec(),
            move |_, kind, event| {
                if matches!(
                    kind,
                    CGEventType::LeftMouseDown
                        | CGEventType::RightMouseDown
                        | CGEventType::OtherMouseDown
                ) {
                    if let Some(top) = primary_top() {
                        let location = event.location();
                        let point = Point {
                            x: location.x,
                            y: top - location.y,
                        };
                        received.borrow_mut().push(MousePress {
                            point,
                            on_controls: hits_spot_on_controls(point),
                        });
                    }
                }
                None
            },
        )
        .ok()
        .and_then(|tap| {
            let source = tap.mach_port.create_runloop_source(0).ok()?;
            // The callback and polling both run on the main event loop.
            CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopCommonModes });
            tap.enable();
            Some((tap, source))
        });
        Self {
            listener,
            presses,
            mouse_state: MouseState::read(),
        }
    }

    pub fn outside_press(&mut self, hole: Rect, cursor: Point) -> bool {
        let mut presses = self.presses.borrow_mut();
        let current = MouseState::read();
        let new_press = current.new_press_since(&self.mouse_state);
        self.mouse_state = current;
        // A tap can be installed but stop receiving events. Keep the polling
        // fallback available while preferring exact positions when delivered.
        let outside = should_pause_for_click(hole, &presses, || {
            new_press.then(|| MousePress {
                point: cursor,
                on_controls: hits_spot_on_controls(cursor),
            })
        });
        presses.clear();
        outside
    }

    pub fn discard(&mut self) {
        self.presses.borrow_mut().clear();
        self.mouse_state = MouseState::read();
    }
}

impl Drop for ClickMonitor {
    fn drop(&mut self) {
        if let Some((_, source)) = &self.listener {
            CFRunLoop::get_current().remove_source(source, unsafe { kCFRunLoopCommonModes });
        }
    }
}

fn hits_spot_on_controls(point: Point) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    // AppKit's mouse-down hit test skips our click-through overlay windows.
    let hit = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(
        NSPoint::new(point.x, point.y),
        0,
        mtm,
    );
    hit > 0
        && NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .any(|window| window.windowNumber() == hit && !window.ignoresMouseEvents())
}

pub fn region_visible(region: Rect) -> bool {
    MainThreadMarker::new().is_some_and(|mtm| {
        NSScreen::screens(mtm)
            .iter()
            .any(|screen| ns_rect(screen.frame()).intersection(region).is_some())
    })
}

fn primary_top() -> Option<f64> {
    let mtm = MainThreadMarker::new()?;
    Some(ns_rect(NSScreen::screens(mtm).firstObject()?.frame()).top)
}

pub fn input_permission() -> bool {
    unsafe { CGPreflightListenEventAccess() }
}

pub fn request_input_permission() {
    unsafe { CGRequestListenEventAccess() };
}

const SETTINGS_KEY: &str = "ADHDExpertSettings";

fn preferences() -> Retained<NSUserDefaults> {
    // The same preferences domain is used by the installed app and the standalone build.
    NSUserDefaults::initWithSuiteName(
        NSUserDefaults::alloc(),
        Some(&NSString::from_str("com.spoton.desktop.preferences")),
    )
    .unwrap_or_else(NSUserDefaults::standardUserDefaults)
}

pub fn load_settings() -> Settings {
    let key = NSString::from_str(SETTINGS_KEY);
    let read = |defaults: &NSUserDefaults| {
        defaults
            .stringForKey(&key)
            .and_then(|text| ron::from_str(&text.to_string()).ok())
    };
    read(&preferences())
        .or_else(|| read(&NSUserDefaults::standardUserDefaults()))
        .unwrap_or_default()
}

pub fn save_settings(settings: &Settings) {
    if let Ok(text) = ron::to_string(settings) {
        let value = NSString::from_str(&text);
        // NSString is a valid property-list object.
        unsafe {
            preferences().setObject_forKey(Some(&value), &NSString::from_str(SETTINGS_KEY));
        }
    }
}

#[derive(Clone)]
pub struct WindowInfo {
    pub id: u32,
    pub label: String,
    pub bounds: Rect,
}

pub fn windows(pinned: Option<u32>) -> Vec<WindowInfo> {
    let Some(list) = copy_window_info(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        0,
    ) else {
        return Vec::new();
    };
    let Some(primary_top) = primary_top() else {
        return Vec::new();
    };
    let pid = std::process::id() as i64;
    list.iter()
        .filter_map(|entry| {
            // Quartz returns a Core Foundation dictionary for every window.
            let entry = unsafe { CFType::wrap_under_get_rule(*entry) };
            let dict = entry.downcast::<CFDictionary>()?;
            let field = |name: &str| {
                let key = CFString::new(name);
                let value = *dict.find(key.as_CFTypeRef())?;
                Some(unsafe { CFType::wrap_under_get_rule(value) })
            };
            let number = |name: &str| field(name)?.downcast::<CFNumber>()?.to_i64();
            let string = |name: &str| Some(field(name)?.downcast::<CFString>()?.to_string());
            let id = number("kCGWindowNumber")? as u32;
            if (number("kCGWindowLayer")? != 0 && Some(id) != pinned)
                || number("kCGWindowOwnerPID")? == pid
            {
                return None;
            }
            let dict = field("kCGWindowBounds")?.downcast::<CFDictionary>()?;
            let coordinate = |name: &str| {
                let key = CFString::new(name);
                let value = *dict.find(key.as_CFTypeRef())?;
                unsafe { CFType::wrap_under_get_rule(value) }
                    .downcast::<CFNumber>()?
                    .to_f64()
            };
            let width = coordinate("Width")?;
            let height = coordinate("Height")?;
            if width < 64.0 || height < 48.0 {
                return None;
            }
            let x = coordinate("X")?;
            let top = primary_top - coordinate("Y")?;
            let owner = string("kCGWindowOwnerName").unwrap_or_else(|| "Window".into());
            let label = match string("kCGWindowName").filter(|name| !name.is_empty()) {
                Some(name) => format!("{owner} · {name}"),
                None => format!("{owner} · {} × {} (#{id})", width.round(), height.round()),
            };
            Some(WindowInfo {
                id,
                label,
                bounds: Rect::new(x, top - height, x + width, top),
            })
        })
        .collect()
}

fn ns_rect(frame: NSRect) -> Rect {
    Rect::new(
        frame.origin.x,
        frame.origin.y,
        frame.origin.x + frame.size.width,
        frame.origin.y + frame.size.height,
    )
}

fn native_rect(rect: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.left, rect.bottom),
        NSSize::new(rect.width(), rect.height()),
    )
}

struct ScreenOverlay {
    window: Retained<NSWindow>,
    root: Retained<NSView>,
    dim: Retained<NSImageView>,
    blur: Retained<NSVisualEffectView>,
    geometry: Option<(Rect, Option<Rect>)>,
    mask: Option<Retained<NSImage>>,
    appearance: Option<(Effect, u8)>,
    visible: bool,
}

impl ScreenOverlay {
    fn new(mtm: MainThreadMarker) -> Self {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                native_rect(Rect::new(0.0, 0.0, 1.0, 1.0)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        // Retained owns this window, including while it is ordered offscreen.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setOpaque(false);
        window.setHasShadow(false);
        window.setIgnoresMouseEvents(true);
        window.setCanHide(false);
        window.setHidesOnDeactivate(false);
        window.setExcludedFromWindowsMenu(true);
        window.setSharingType(NSWindowSharingType::None);
        // Floating tools such as HeyClicky can render above normal windows and this overlay.
        window.setLevel(1);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setBackgroundColor(Some(&NSColor::clearColor()));

        let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        let blur = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), NSRect::ZERO);
        blur.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        blur.setState(NSVisualEffectState::Active);
        blur.setMaterial(NSVisualEffectMaterial::HUDWindow);
        let dim = NSImageView::initWithFrame(NSImageView::alloc(mtm), NSRect::ZERO);
        dim.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        root.addSubview(&blur);
        root.addSubview(&dim);
        window.setContentView(Some(&root));
        Self {
            window,
            root,
            blur,
            dim,
            geometry: None,
            mask: None,
            appearance: None,
            visible: false,
        }
    }

    fn show(&mut self, screen: Rect, hole: Option<Rect>, effect: Effect, strength: u8) {
        let new_geometry = (screen, hole);
        let geometry_changed = self.geometry != Some(new_geometry);
        if geometry_changed {
            if self.geometry.map(|old| old.0) != Some(screen) {
                self.window.setFrame_display(native_rect(screen), false);
                self.dim.setFrame(self.root.bounds());
                self.blur.setFrame(self.root.bounds());
            }
            self.mask = Some(mask_image(screen, hole));
            self.geometry = Some(new_geometry);
        }
        let effect_changed = self.appearance.map(|(old_effect, _)| old_effect) != Some(effect);
        if geometry_changed || effect_changed {
            self.update_mask(effect);
        }
        if effect_changed {
            self.dim.setHidden(effect == Effect::Blur);
            self.blur.setHidden(effect != Effect::Blur);
        }
        if self.appearance != Some((effect, strength)) {
            self.window.setAlphaValue(f64::from(strength) / 100.0);
            self.appearance = Some((effect, strength));
        }
        if !self.visible {
            self.window.orderFrontRegardless();
            self.visible = true;
        }
    }

    fn update_mask(&self, effect: Effect) {
        if effect == Effect::Blur {
            self.dim.setImage(None);
            self.blur.setMaskImage(self.mask.as_deref());
        } else {
            self.blur.setMaskImage(None);
            self.dim.setImage(self.mask.as_deref());
        }
    }

    fn hide(&mut self) {
        if self.visible {
            self.window.orderOut(None);
            self.visible = false;
        }
    }
}

impl Drop for ScreenOverlay {
    fn drop(&mut self) {
        self.hide();
    }
}

fn cg_rect(rect: Rect) -> CGRect {
    CGRect::new(
        &CGPoint::new(rect.left, rect.bottom),
        &CGSize::new(rect.width(), rect.height()),
    )
}

fn mask_bitmap(screen: Rect, hole: Option<Rect>) -> CGContext {
    // A single alpha mask avoids separately composited edges between overlay windows.
    // Logical-pixel resolution is sufficient for this flat fill and rectangular cutout.
    let width = screen.width().round().max(1.0);
    let height = screen.height().round().max(1.0);
    let context = CGContext::create_bitmap_context(
        None,
        width as usize,
        height as usize,
        8,
        0,
        &CGColorSpace::create_device_rgb(),
        kCGImageAlphaPremultipliedLast,
    );
    context.set_rgb_fill_color(0.0, 0.0, 0.0, 1.0);
    context.fill_rect(cg_rect(Rect::new(0.0, 0.0, width, height)));
    if let Some(hole) = hole {
        context.clear_rect(cg_rect(Rect::new(
            hole.left - screen.left,
            hole.bottom - screen.bottom,
            hole.right - screen.left,
            hole.top - screen.bottom,
        )));
    }
    context
}

fn mask_image(screen: Rect, hole: Option<Rect>) -> Retained<NSImage> {
    let context = mask_bitmap(screen, hole);
    let size = NSSize::new(context.width() as f64, context.height() as f64);
    let image = context.create_image().expect("valid spotlight bitmap");
    // Both crates wrap the same Core Graphics type. The image remains alive throughout
    // the initializer, and NSImage owns its representation afterward.
    let native_image = unsafe { &*image.as_ptr().cast::<objc2_core_graphics::CGImage>() };
    NSImage::initWithCGImage_size(NSImage::alloc(), native_image, size)
}

#[derive(Default)]
pub struct Desktop {
    overlays: Vec<ScreenOverlay>,
}

impl Desktop {
    pub fn apply(&mut self, hole: Option<Rect>, effect: Effect, strength: u8) {
        let Some(hole) = hole.filter(|_| strength > 0) else {
            self.overlays.iter_mut().for_each(ScreenOverlay::hide);
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let screens = NSScreen::screens(mtm);
        self.overlays.truncate(screens.len());
        self.overlays
            .resize_with(screens.len(), || ScreenOverlay::new(mtm));
        // Align the cutout to logical pixels so subpixel pointer moves can reuse the mask.
        let hole = Rect::new(
            hole.left.round(),
            hole.bottom.round(),
            hole.right.round(),
            hole.top.round(),
        );
        for (screen, overlay) in screens.iter().zip(&mut self.overlays) {
            let bounds = ns_rect(screen.frame());
            let cutout = bounds.intersection(hole);
            if cutout == Some(bounds) {
                overlay.hide();
            } else {
                overlay.show(bounds, cutout, effect, strength);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missed_tap_events_can_pause_without_overriding_exact_clicks() {
        let hole = Rect::new(0.0, 0.0, 100.0, 100.0);
        let outside = || {
            Some(MousePress {
                point: Point { x: 110.0, y: 40.0 },
                on_controls: false,
            })
        };
        assert!(should_pause_for_click(hole, &[], outside));
        assert!(!should_pause_for_click(
            hole,
            &[MousePress {
                point: Point { x: 50.0, y: 40.0 },
                on_controls: false,
            }],
            outside
        ));
        assert!(!should_pause_for_click(
            hole,
            &[MousePress {
                point: Point { x: 110.0, y: 40.0 },
                on_controls: true,
            }],
            outside
        ));
    }

    #[test]
    fn pinned_region_mask_has_a_clear_cutout_and_no_horizontal_seams() {
        let screen = Rect::new(-20.0, 10.0, 44.0, 58.0);
        let hole = Rect::new(-7.0, 24.0, 10.0, 34.0);
        let mut bitmap = mask_bitmap(screen, Some(hole));
        let stride = bitmap.bytes_per_row();
        let data = bitmap.data();
        for y in 0..48 {
            for x in 0..64 {
                let in_cutout = (13..30).contains(&x) && (24..34).contains(&y);
                assert_eq!(
                    data[y * stride + x * 4 + 3],
                    if in_cutout { 0 } else { 255 }
                );
            }
        }
    }
}
