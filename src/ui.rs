//! The menu bar item and its menu. Everything the user can see or change is here.

use crate::engine::{Handle, Order, Shared};
use crate::library::{self, Entry};
use crate::output;
use crate::pack::Pack;
use crate::simulate;
use crate::sys::{CGPreflightListenEventAccess, CGRequestListenEventAccess, IsSecureEventInputEnabled};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed};

const WIDTH: f64 = 272.0;
/// Where menu item titles start, so that the custom rows line up with them.
const LEFT: f64 = 30.0;
const RIGHT: f64 = 16.0;

const FIRST_PACK: &str = "topre";
const MENU_ICON: &[u8] = include_bytes!("../assets/menu.svg");
const SETTINGS_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent";
const CREDITS: &str = "Keyboard sounds from Mechvibes \
(https://mechvibes.com), recorded by Hai Nguyen, licensed CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). \
Trimmed, leveled, converted and in part layered for this app.\n\n\
Your keys are never stored or sent.";

/// For looking at the app and measuring it.
#[derive(Clone, Copy, Default)]
pub struct Options {
    /// Made-up keys per second, and for how many seconds. Silent, and never listens to the keyboard.
    pub simulate: Option<(f32, f32)>,
    /// Open the menu for three seconds.
    pub show_menu: bool,
}

/// The menu items that change.
struct Parts {
    on: Retained<NSMenuItem>,
    status: Retained<NSTextField>,
    meter: Retained<NSLevelIndicator>,
    allow: Retained<NSMenuItem>,
    sound_header: Retained<NSMenuItem>,
    import: Retained<NSMenuItem>,
    key_ups: Retained<NSMenuItem>,
    login: Retained<NSMenuItem>,
}

pub struct Ivars {
    options: Options,
    engine: RefCell<Handle>,
    item: OnceCell<Retained<NSStatusItem>>,
    parts: OnceCell<Parts>,
    packs: RefCell<Vec<(Entry, Retained<NSMenuItem>)>>,
    /// Runs while the menu is open, to move the strike meter.
    refresh: RefCell<Option<Retained<NSTimer>>>,
    /// Runs after the user asked for permission, until it is there.
    waiting: RefCell<Option<Retained<NSTimer>>>,
    seen_strikes: Cell<u32>,
    activity: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
}

define_class!(
    // SAFETY: NSObject may be subclassed freely, and this type has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TypefeltDelegate"]
    #[ivars = Ivars]
    pub struct Delegate;

    // SAFETY: no requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the signatures match the protocol.
    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _: &NSNotification) {
            self.build();
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn terminating(&self, _: &NSNotification) {
            // Puts the motion sensor and sound output back to sleep before the process ends.
            self.ivars().engine.borrow_mut().quit();
        }
    }

    // SAFETY: the signatures match the protocol.
    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn needs_update(&self, menu: &NSMenu) {
            if self.ivars().parts.get().is_none() {
                self.fill(menu);
            }
            self.update();
        }

        #[unsafe(method(menuWillOpen:))]
        fn will_open(&self, _: &NSMenu) {
            // Menus track the mouse in their own run loop mode, which ordinary timers do not run in.
            let t = unsafe { NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(1.0 / 30.0, self, sel!(refresh:), None, true) };
            unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes) };
            self.ivars().refresh.replace(Some(t));
        }

        #[unsafe(method(menuDidClose:))]
        fn did_close(&self, _: &NSMenu) {
            if let Some(t) = self.ivars().refresh.take() {
                t.invalidate();
            }
        }
    }

    impl Delegate {
        #[unsafe(method(refresh:))]
        fn refresh(&self, _: &NSTimer) {
            let v = self.ivars();
            let (Some(p), engine) = (v.parts.get(), v.engine.borrow()) else { return };
            let n = engine.shared.strikes.load(Acquire);
            let now = p.meter.doubleValue();
            let next = if n != v.seen_strikes.replace(n) { f32::from_bits(engine.shared.strength.load(Relaxed)) as f64 } else { now * 0.93 };
            if (next - now).abs() > 0.002 {
                p.meter.setDoubleValue(next);
            }
            let text = NSString::from_str(&self.status());
            if *p.status.stringValue() != *text {
                p.status.setStringValue(&text);
            }
        }

        #[unsafe(method(toggle:))]
        fn toggle(&self, _: &AnyObject) {
            defaults().setBool_forKey(!is_on(), &key("on"));
            self.apply_on();
        }

        #[unsafe(method(volume:))]
        fn volume(&self, sender: &NSSlider) {
            self.shared().volume.store(sender.floatValue().to_bits(), Relaxed);
            defaults().setFloat_forKey(sender.floatValue(), &key("volume"));
        }

        #[unsafe(method(damping:))]
        fn damping(&self, sender: &NSSlider) {
            self.shared().damping.store(sender.floatValue().to_bits(), Relaxed);
            defaults().setFloat_forKey(sender.floatValue(), &key("damping"));
        }

        #[unsafe(method(sensitivity:))]
        fn sensitivity(&self, sender: &NSSlider) {
            self.shared().sensitivity.store(sender.floatValue().to_bits(), Relaxed);
            defaults().setFloat_forKey(sender.floatValue(), &key("sensitivity"));
        }

        #[unsafe(method(choosePack:))]
        fn choose_pack(&self, sender: &NSMenuItem) {
            if let Some((e, _)) = self.ivars().packs.borrow().get(sender.tag() as usize) {
                self.use_pack(e, true);
            }
        }

        #[unsafe(method(importPack:))]
        fn import_pack(&self, _: &AnyObject) {
            self.import();
        }

        #[unsafe(method(showImported:))]
        fn show_imported(&self, _: &AnyObject) {
            let folder = library::imported_folder();
            let _ = std::fs::create_dir_all(&folder);
            NSWorkspace::sharedWorkspace().openURL(&NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy())));
        }

        #[unsafe(method(keyUps:))]
        fn key_ups(&self, _: &AnyObject) {
            let on = !self.shared().key_up_sounds.load(Relaxed);
            self.shared().key_up_sounds.store(on, Relaxed);
            defaults().setBool_forKey(on, &key("keyUpSounds"));
        }

        #[unsafe(method(login:))]
        fn login(&self, _: &AnyObject) {
            if let Err(why) = set_opens_at_login(!opens_at_login()) {
                self.complain("Typefelt could not change its login setting", &why);
            }
        }

        #[unsafe(method(allow:))]
        fn allow(&self, _: &AnyObject) {
            // The first call makes macOS list the app under Input Monitoring; the switch is the user's.
            // SAFETY: no preconditions.
            unsafe { CGRequestListenEventAccess() };
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(SETTINGS_PANE)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
            let t = unsafe { NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(1.0, self, sel!(allowed:), None, true) };
            if let Some(old) = self.ivars().waiting.replace(Some(t)) {
                old.invalidate();
            }
        }

        #[unsafe(method(allowed:))]
        fn allowed(&self, _: &NSTimer) {
            if may_listen() {
                self.apply_on();
                if let Some(t) = self.ivars().waiting.take() {
                    t.invalidate();
                }
            }
        }

        #[unsafe(method(about:))]
        fn about(&self, _: &AnyObject) {
            let app = NSApplication::sharedApplication(self.mtm());
            app.activate();
            let font = NSFont::systemFontOfSize(11.0);
            let color = NSColor::labelColor();
            // SAFETY: the attribute names go with a font and a color, and the option with an
            // attributed string.
            unsafe {
                let look = NSDictionary::<NSString, AnyObject>::from_slices(&[NSFontAttributeName, NSForegroundColorAttributeName], &[font.as_ref(), color.as_ref()]);
                let credits = NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(CREDITS), Some(&look));
                let options = NSDictionary::<NSString, AnyObject>::from_slices(&[NSAboutPanelOptionCredits], &[credits.as_ref()]);
                app.orderFrontStandardAboutPanelWithOptions(&options);
            }
        }

        #[unsafe(method(closeMenu:))]
        fn close_menu(&self, _: &NSTimer) {
            if let Some(m) = self.ivars().item.get().and_then(|i| i.menu(self.mtm())) {
                m.cancelTracking();
            }
        }

        #[unsafe(method(showMenu:))]
        fn show_menu(&self, _: &NSTimer) {
            // SAFETY: `closeMenu:` is a method of this class; menus run timers of the common modes.
            unsafe {
                let t = NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(3.0, self, sel!(closeMenu:), None, false);
                NSRunLoop::currentRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
            }
            if let Some(b) = self.ivars().item.get().and_then(|i| i.button(self.mtm())) {
                // SAFETY: opens the menu as a click would.
                unsafe { b.performClick(None) };
            }
        }
    }
);

fn key(name: &str) -> Retained<NSString> {
    NSString::from_str(name)
}

fn defaults() -> Retained<NSUserDefaults> {
    NSUserDefaults::standardUserDefaults()
}

fn is_on() -> bool {
    defaults().boolForKey(&key("on"))
}

fn may_listen() -> bool {
    // SAFETY: only looks, never asks.
    unsafe { CGPreflightListenEventAccess() }
}

fn label(text: &str, size: f64, color: &NSColor, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    l.setTextColor(Some(color));
    l
}

/// What VoiceOver says for a control without a title.
fn describe(view: &NSView, text: &str) {
    // SAFETY: every NSView has this setter, which copies the string.
    unsafe { msg_send![view, setAccessibilityLabel: &*NSString::from_str(text)] }
}

fn frame(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

/// SMAppService, which is all that is needed of ServiceManagement.
fn login_service() -> Option<Retained<AnyObject>> {
    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}
    // SAFETY: a class method without arguments that returns an object.
    AnyClass::get(c"SMAppService").map(|c| unsafe { msg_send![c, mainAppService] })
}

fn opens_at_login() -> bool {
    // SAFETY: `status` returns an NSInteger; 1 is enabled.
    let status: Option<isize> = login_service().map(|s| unsafe { msg_send![&s, status] });
    status == Some(1)
}

fn set_opens_at_login(on: bool) -> Result<(), String> {
    let s = login_service().ok_or("This version of macOS does not support it.")?;
    // SAFETY: both methods take an NSError out-parameter and return BOOL.
    let r: Result<(), Retained<NSError>> = unsafe { if on { msg_send![&s, registerAndReturnError: _] } else { msg_send![&s, unregisterAndReturnError: _] } };
    r.map_err(|e| e.localizedDescription().to_string())
}

impl Delegate {
    fn new(options: Options, engine: Handle, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            options,
            engine: RefCell::new(engine),
            item: OnceCell::new(),
            parts: OnceCell::new(),
            packs: RefCell::default(),
            refresh: RefCell::default(),
            waiting: RefCell::default(),
            seen_strikes: Cell::new(0),
            activity: RefCell::default(),
        });
        // SAFETY: NSObject's plain initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn shared(&self) -> Arc<Shared> {
        self.ivars().engine.borrow().shared.clone()
    }

    fn send(&self, o: Order) {
        self.ivars().engine.borrow().send(o);
    }

    fn command(&self, title: &str, action: objc2::runtime::Sel, shortcut: &str) -> Retained<NSMenuItem> {
        // SAFETY: every action used is a method of this class that takes the sender.
        unsafe {
            let i = NSMenuItem::initWithTitle_action_keyEquivalent(self.mtm().alloc(), &NSString::from_str(title), Some(action), &NSString::from_str(shortcut));
            i.setTarget(Some(self));
            i
        }
    }

    /// A menu item that holds a view.
    fn row(&self, height: f64, views: &[&NSView]) -> Retained<NSMenuItem> {
        let v = NSView::initWithFrame(self.mtm().alloc(), frame(0.0, 0.0, WIDTH, height));
        v.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        for s in views {
            v.addSubview(s);
        }
        let i = NSMenuItem::new(self.mtm());
        i.setView(Some(&v));
        i
    }

    fn slider(&self, name: &str, help: &str, value: f32, action: objc2::runtime::Sel) -> Retained<NSMenuItem> {
        let mtm = self.mtm();
        let l = label(name, 13.0, &NSColor::labelColor(), mtm);
        l.setFrame(frame(LEFT - 2.0, 4.0, 82.0, 17.0));
        // SAFETY: the action is a method of this class that takes an NSSlider.
        let s = unsafe { NSSlider::sliderWithValue_minValue_maxValue_target_action(value as f64, 0.0, 1.0, Some(self), Some(action), mtm) };
        s.setFrame(frame(LEFT + 82.0, 3.0, WIDTH - LEFT - 82.0 - RIGHT, 20.0));
        s.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        s.setToolTip(Some(&NSString::from_str(help)));
        describe(&s, name);
        self.row(26.0, &[&l, &s])
    }

    fn build(&self) {
        let (mtm, v) = (self.mtm(), self.ivars());
        let d = defaults();
        // Values used until the user changes them.
        let (yes, volume, damping, sensitivity, pack) =
            (NSNumber::new_bool(true), NSNumber::new_f32(0.7), NSNumber::new_f32(1.0), NSNumber::new_f32(0.5), key(FIRST_PACK));
        let names = ["on", "keyUpSounds", "volume", "damping", "sensitivity", "pack"].map(key);
        let values: [&AnyObject; 6] = [&yes, &yes, &volume, &damping, &sensitivity, &pack];
        // SAFETY: plain property list values.
        unsafe { d.registerDefaults(&NSDictionary::from_slices(&names.each_ref().map(|k| &**k), &values)) };
        let shared = self.shared();
        let (volume, sensitivity) = (d.floatForKey(&key("volume")), d.floatForKey(&key("sensitivity")));
        let silent = v.options.simulate.is_some();
        shared.volume.store(if silent { 0.0 } else { volume }.to_bits(), Relaxed);
        shared.damping.store(d.floatForKey(&key("damping")).to_bits(), Relaxed);
        shared.sensitivity.store(sensitivity.to_bits(), Relaxed);
        shared.key_up_sounds.store(d.boolForKey(&key("keyUpSounds")), Relaxed);

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        if let (Some(b), Some(icon)) = (item.button(mtm), NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(MENU_ICON))) {
            icon.setTemplate(true);
            icon.setSize(NSSize::new(18.0, 18.0));
            b.setImage(Some(&icon));
            describe(&b, "Typefelt");
        }
        // Empty until it is opened for the first time: its sliders and labels would cost 3 MB.
        let menu = NSMenu::new(mtm);
        menu.setMinimumWidth(WIDTH);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        item.setMenu(Some(&menu));
        let _ = v.item.set(item);

        if let Some((per_second, seconds)) = v.options.simulate {
            // From here on the engine refuses to listen to the real keyboard.
            self.send(Order::Measure);
            self.load_chosen_pack();
            self.simulate(per_second, seconds);
        } else {
            self.load_chosen_pack();
            self.apply_on();
        }
        if v.options.show_menu {
            // SAFETY: `showMenu:` is a method of this class.
            unsafe { NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(0.5, self, sel!(showMenu:), None, false) };
        }
    }

    /// Creates the menu's contents.
    fn fill(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        let shared = self.shared();
        let volume = defaults().floatForKey(&key("volume"));
        let sensitivity = f32::from_bits(shared.sensitivity.load(Relaxed));

        // Header: name and what is going on.
        let name = label("Typefelt", 13.0, &NSColor::labelColor(), mtm);
        name.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
        name.setFrame(frame(LEFT - 2.0, 22.0, WIDTH - LEFT - RIGHT, 17.0));
        let status = label("", 11.0, &NSColor::secondaryLabelColor(), mtm);
        status.setFrame(frame(LEFT - 2.0, 5.0, WIDTH - LEFT - RIGHT, 15.0));
        status.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

        let meter = NSLevelIndicator::new(mtm);
        meter.setLevelIndicatorStyle(NSLevelIndicatorStyle::ContinuousCapacity);
        meter.setMinValue(0.0);
        meter.setMaxValue(1.0);
        meter.setFillColor(Some(&NSColor::controlAccentColor()));
        meter.sizeToFit();
        let tall = meter.frame().size.height;
        meter.setFrame(frame(LEFT + 82.0, (24.0 - tall) / 2.0, WIDTH - LEFT - 82.0 - RIGHT, tall));
        meter.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        describe(&meter, "Strength of the last strike");
        let strike = label("Last strike", 13.0, &NSColor::labelColor(), mtm);
        strike.setFrame(frame(LEFT - 2.0, 3.0, 82.0, 17.0));

        let parts = Parts {
            allow: self.command("Allow Keyboard Access\u{2026}", sel!(allow:), ""),
            sound_header: NSMenuItem::sectionHeaderWithTitle(&key("Sound"), mtm),
            import: self.command("Import Mechvibes Pack\u{2026}", sel!(importPack:), ""),
            key_ups: self.command("Key-Up Sounds", sel!(keyUps:), ""),
            login: self.command("Open at Login", sel!(login:), ""),
            on: self.command("Key Sounds", sel!(toggle:), ""),
            status,
            meter,
        };
        // With Option held, "Import" becomes a way to the imported packs, to look at or delete them.
        let show = self.command("Show Imported Packs in Finder", sel!(showImported:), "");
        show.setAlternate(true);
        show.setKeyEquivalentModifierMask(NSEventModifierFlags::Option);
        let quit = self.command("Quit Typefelt", sel!(terminate:), "q");
        // SAFETY: `terminate:` belongs to the application object.
        unsafe { quit.setTarget(Some(&NSApplication::sharedApplication(mtm))) };

        for i in [
            &self.row(44.0, &[&name, &parts.status]),
            &parts.allow,
            &parts.on,
            &parts.key_ups,
            &NSMenuItem::separatorItem(mtm),
            &self.slider("Volume", "How loud the keys are", volume, sel!(volume:)),
            &self.slider(
                "Damping",
                "Far left: the bare switch. Far right: soft and creamy, as on a foam-filled keyboard.",
                f32::from_bits(shared.damping.load(Relaxed)),
                sel!(damping:),
            ),
            &self.slider(
                "Sensitivity",
                "Far left: every key sounds the same. Far right: small differences in force sound large.",
                sensitivity,
                sel!(sensitivity:),
            ),
            &self.row(24.0, &[&strike, &parts.meter]),
            &NSMenuItem::separatorItem(mtm),
            &parts.sound_header,
            &NSMenuItem::separatorItem(mtm),
            &parts.import,
            &show,
            &parts.login,
            &NSMenuItem::separatorItem(mtm),
            &self.command("About Typefelt", sel!(about:), ""),
            &quit,
        ] {
            menu.addItem(i);
        }
        let _ = self.ivars().parts.set(parts);
        self.list_packs(menu);
    }

    /// Makes the engine match the switch.
    fn apply_on(&self) {
        let on = is_on();
        self.send(Order::Listen(on));
        // While on, macOS must not nap the app or batch up its wake-ups.
        let info = NSProcessInfo::processInfo();
        if let Some(a) = self.ivars().activity.take() {
            // SAFETY: the token came from the call below.
            unsafe { info.endActivity(&a) };
        }
        if on {
            let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep | NSActivityOptions::LatencyCritical;
            self.ivars().activity.replace(Some(info.beginActivityWithOptions_reason(options, &key("Playing key sounds"))));
        }
        if let Some(b) = self.ivars().item.get().and_then(|i| i.button(self.mtm())) {
            b.setAppearsDisabled(!on);
        }
    }

    fn status(&self) -> String {
        let state = self.shared().state.lock().unwrap().clone();
        if self.ivars().options.simulate.is_some() {
            return "Measuring with made-up keys".into();
        }
        if !is_on() {
            return "Off".into();
        }
        if !may_listen() {
            return "Needs permission to hear your keys".into();
        }
        // SAFETY: no preconditions.
        if unsafe { IsSecureEventInputEnabled() } != 0 {
            return "Paused: an app has secure input on".into();
        }
        match state {
            s if !s.listening => "Could not listen. Quit and open again.".into(),
            s if s.no_sound.is_some() => "No sound output".into(),
            _ if output::muted() => "Resting: this Mac is muted".into(),
            s if s.no_sensor.is_some() => "No motion sensor: all strikes equal".into(),
            s if s.device_delay > 60.0 => format!("This output lags by about {:.0} ms", s.device_delay),
            _ => "Louder and brighter the harder you type".into(),
        }
    }

    /// Brings the menu up to date just before it opens.
    fn update(&self) {
        let Some(p) = self.ivars().parts.get() else { return };
        let on = is_on();
        let tick = |i: &NSMenuItem, on: bool| i.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        tick(&p.on, on);
        // Permission may have come since the last look.
        if on && may_listen() && self.ivars().options.simulate.is_none() && !self.shared().state.lock().unwrap().listening {
            self.apply_on();
        }
        p.status.setStringValue(&NSString::from_str(&self.status()));
        p.allow.setHidden(may_listen());
        tick(&p.key_ups, self.shared().key_up_sounds.load(Relaxed));
        tick(&p.login, opens_at_login());
        p.meter.setDoubleValue(0.0);
        self.ivars().seen_strikes.set(self.shared().strikes.load(Acquire));
        let chosen = defaults().stringForKey(&key("pack")).map(|s| s.to_string());
        for (e, i) in self.ivars().packs.borrow().iter() {
            tick(i, Some(&e.id) == chosen.as_ref());
        }
    }

    /// Fills the Sound section.
    fn list_packs(&self, menu: &NSMenu) {
        let v = self.ivars();
        let Some(p) = v.parts.get() else { return };
        for (_, i) in v.packs.take() {
            menu.removeItem(&i);
        }
        let start = menu.indexOfItem(&p.sound_header) + 1;
        let packs = library::list().into_iter().enumerate().map(|(n, e)| {
            let i = self.command(&e.name, sel!(choosePack:), "");
            i.setTag(n as isize);
            menu.insertItem_atIndex(&i, start + n as isize);
            (e, i)
        });
        let packs = packs.collect();
        v.packs.replace(packs);
    }

    fn load_chosen_pack(&self) {
        let chosen = defaults().stringForKey(&key("pack")).map(|s| s.to_string()).unwrap_or_default();
        let packs = library::list();
        let find = |id: &str| packs.iter().find(|e| e.id == id);
        if let Some(e) = find(&chosen).or_else(|| find(FIRST_PACK)).or(packs.first()) {
            self.use_pack(e, false);
            if e.id != chosen {
                // The chosen pack is gone. Remember the one in use, so that the menu ticks it.
                // SAFETY: a string is a property list value.
                unsafe { defaults().setObject_forKey(Some(&NSString::from_str(&e.id)), &key("pack")) };
            }
        }
    }

    fn use_pack(&self, e: &Entry, preview: bool) {
        match Pack::open(&e.path) {
            Ok(p) => {
                self.send(Order::Pack(Arc::new(p)));
                if preview {
                    // SAFETY: a string is a property list value.
                    unsafe { defaults().setObject_forKey(Some(&NSString::from_str(&e.id)), &key("pack")) };
                    self.send(Order::Preview);
                }
            }
            Err(why) => self.complain(&format!("\u{201c}{}\u{201d} could not be opened", e.name), &why),
        }
    }

    fn import(&self) {
        let mtm = self.mtm();
        NSApplication::sharedApplication(mtm).activate();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseDirectories(true);
        panel.setCanChooseFiles(false);
        panel.setMessage(Some(&key("Choose a Mechvibes sound pack: the folder that contains config.json.")));
        panel.setPrompt(Some(&key("Import")));
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(folder) = panel.URLs().firstObject().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string())) else { return };
        // A long pack takes a second or so to convert, which is not worth a progress window.
        match library::import(&folder) {
            Ok(id) => {
                if let Some(menu) = self.ivars().item.get().and_then(|i| i.menu(mtm)) {
                    self.list_packs(&menu);
                }
                if let Some((e, _)) = self.ivars().packs.borrow().iter().find(|(e, _)| e.id == id) {
                    self.use_pack(e, true);
                }
            }
            Err(why) => self.complain("This pack could not be imported", &why),
        }
    }

    fn complain(&self, what: &str, why: &str) {
        NSApplication::sharedApplication(self.mtm()).activate();
        let a = NSAlert::new(self.mtm());
        a.setMessageText(&NSString::from_str(what));
        a.setInformativeText(&NSString::from_str(why));
        a.runModal();
    }

    fn simulate(&self, per_second: f32, seconds: f32) {
        let remote = self.ivars().engine.borrow().remote();
        std::thread::spawn(move || {
            simulate::run(&remote, per_second, seconds);
            // SAFETY: asks the main thread to run the application's own `terminate:`.
            unsafe {
                let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
                let _: () = msg_send![app, performSelectorOnMainThread: sel!(terminate:), withObject: std::ptr::null::<AnyObject>(), waitUntilDone: false];
            }
        });
    }
}

/// `kill` and Ctrl-C should end the app like Quit does, so that the motion sensor is switched off.
fn quit_on_signals() {
    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        static _dispatch_source_type_signal: c_void;
        fn dispatch_source_create(kind: *const c_void, handle: usize, mask: usize, queue: *const c_void) -> *mut c_void;
        fn dispatch_source_set_event_handler_f(source: *mut c_void, f: extern "C" fn(*mut c_void));
        fn dispatch_resume(object: *mut c_void);
        fn signal(number: i32, handler: usize) -> usize;
    }
    extern "C" fn quit(_: *mut c_void) {
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }
    for number in [2, 15] {
        // SAFETY: ignores the default action (1 is SIG_IGN) and handles the signal on the main queue.
        // The sources live as long as the process.
        unsafe {
            signal(number, 1);
            let s = dispatch_source_create(&raw const _dispatch_source_type_signal, number as usize, 0, &raw const _dispatch_main_q);
            dispatch_source_set_event_handler_f(s, quit);
            dispatch_resume(s);
        }
    }
}

pub fn run(options: Options) {
    let mtm = MainThreadMarker::new().expect("called on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    quit_on_signals();
    let delegate = Delegate::new(options, Handle::spawn(Arc::default()), mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
