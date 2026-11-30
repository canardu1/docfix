//! Interfaccia nativa AppKit: finestra con anteprima originale + risultato,
//! drag & drop, pannelli apri/salva.

use std::cell::{OnceCell, RefCell};

use objc2::rc::{Retained, Weak};
use objc2::runtime::Bool;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, ClassType, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSEvent,
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
    NSBackingStoreType, NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSButton, NSColor,
    NSCompositingOperation, NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSFont,
    NSImage, NSImageCompressionFactor, NSImageScaling, NSImageView, NSMenu, NSMenuItem,
    NSModalResponseOK, NSOpenPanel, NSPasteboardTypeFileURL, NSSavePanel, NSTextAlignment,
    NSTextField, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::CGPoint;
use objc2_foundation::{
    ns_string, MainThreadMarker, NSArray, NSDictionary, NSNotification, NSNumber, NSObject, NSPoint,
    NSProcessInfo, NSRect, NSSize, NSString, NSURL,
};
use objc2_uniform_type_identifiers::{UTTypeJPEG, UTTypePNG};

use crate::pipeline::{self, Corners};

// ---------------------------------------------------------------------------
// RootView: vista contenuto della finestra, accetta drag & drop di file.
// ---------------------------------------------------------------------------

pub struct RootViewIvars {
    delegate: RefCell<Option<Weak<AppDelegate>>>,
}

define_class!(
    #[unsafe(super = objc2_app_kit::NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "RootView"]
    #[ivars = RootViewIvars]
    pub struct RootView;

    unsafe impl NSObjectProtocol for RootView {}

    unsafe impl NSDraggingDestination for RootView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if dragged_url(sender).is_some() {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Bool {
            let Some(url) = dragged_url(sender) else {
                return Bool::NO;
            };
            if let Some(delegate) = self.ivars().delegate.borrow().as_ref().and_then(|w| w.load()) {
                delegate.process_url(&url);
                Bool::YES
            } else {
                Bool::NO
            }
        }
    }
);

impl RootView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RootViewIvars {
            delegate: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn set_delegate(&self, delegate: &AppDelegate) {
        *self.ivars().delegate.borrow_mut() = Some(Weak::new(delegate));
    }
}

/// Estrae il primo URL di file dal pasteboard di trascinamento.
fn dragged_url(info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<Retained<NSURL>> {
    unsafe {
        let pb = info.draggingPasteboard();
        let classes = NSArray::from_slice(&[NSURL::class()]);
        let objects = pb.readObjectsForClasses_options(&classes, None)?;
        if objects.count() == 0 {
            return None;
        }
        let first = objects.firstObject()?;
        first.downcast::<NSURL>().ok()
    }
}

// ---------------------------------------------------------------------------
// DocView: anteprima "prima" con overlay dei bordi rilevati.
// ---------------------------------------------------------------------------

pub struct DocViewIvars {
    image: RefCell<Option<Retained<NSImage>>>,
    corners: RefCell<Option<Corners>>,
    dragging: RefCell<Option<usize>>,
    delegate: RefCell<Option<Weak<AppDelegate>>>,
}

define_class!(
    #[unsafe(super = objc2_app_kit::NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "DocView"]
    #[ivars = DocViewIvars]
    pub struct DocView;

    unsafe impl NSObjectProtocol for DocView {}

    impl DocView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            let bounds = self.bounds();

            // Light gray scanner-style background.
            NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.92, 0.94, 1.0).set();
            NSBezierPath::bezierPathWithRect(bounds).fill();

            if self.ivars().image.borrow().is_none() {
                return;
            }
            let draw_rect = self.image_draw_rect();
            let image = self.ivars().image.borrow();
            let image = image.as_ref().unwrap();

            image.drawInRect_fromRect_operation_fraction(
                draw_rect,
                NSRect::ZERO,
                NSCompositingOperation::SourceOver,
                1.0,
            );
            drop(image);

            // Detected-edges overlay.
            let corners = self.ivars().corners.borrow();
            if let Some(c) = corners.as_ref() {
                let map = |p: CGPoint| self.view_point_for_normalized(p, draw_rect);

                let path = NSBezierPath::new();
                path.moveToPoint(map(c.top_left));
                path.lineToPoint(map(c.top_right));
                path.lineToPoint(map(c.bottom_right));
                path.lineToPoint(map(c.bottom_left));
                path.closePath();
                path.setLineWidth(3.0);
                NSColor::systemGreenColor().set();
                path.stroke();

                // Corner handles (draggable).
                for p in [c.top_left, c.top_right, c.bottom_right, c.bottom_left] {
                    let pt = map(p);
                    let r = 14.0;
                    let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                        NSPoint::new(pt.x - r / 2.0, pt.y - r / 2.0),
                        NSSize::new(r, r),
                    ));
                    NSColor::systemGreenColor().set();
                    dot.fill();
                    dot.setLineWidth(2.0);
                    NSColor::whiteColor().set();
                    dot.stroke();
                }
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pt = self.event_point(event);
            let draw_rect = self.image_draw_rect();
            let corners = self.ivars().corners.borrow();
            if let Some(c) = corners.as_ref() {
                let pts = [c.top_left, c.top_right, c.bottom_right, c.bottom_left];
                for (i, p) in pts.iter().enumerate() {
                    let vp = self.view_point_for_normalized(*p, draw_rect);
                    let dx = vp.x - pt.x;
                    let dy = vp.y - pt.y;
                    if (dx * dx + dy * dy).sqrt() < 22.0 {
                        *self.ivars().dragging.borrow_mut() = Some(i);
                        return;
                    }
                }
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let drag = *self.ivars().dragging.borrow();
            let Some(idx) = drag else { return };
            let pt = self.event_point(event);
            let draw_rect = self.image_draw_rect();
            let mut corners = self.ivars().corners.borrow_mut();
            if let Some(c) = corners.as_mut() {
                let np = self.normalized_for_view_point(pt, draw_rect);
                match idx {
                    0 => c.top_left = np,
                    1 => c.top_right = np,
                    2 => c.bottom_right = np,
                    _ => c.bottom_left = np,
                }
                drop(corners);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            let drag = self.ivars().dragging.borrow_mut().take();
            if drag.is_none() {
                return;
            }
            // Reprocess with the new corners.
            let corners = *self.ivars().corners.borrow();
            if let (Some(c), Some(delegate)) = (
                corners,
                self.ivars().delegate.borrow().as_ref().and_then(|w| w.load()),
            ) {
                delegate.reprocess_manual(c);
            }
        }
    }
);

impl DocView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DocViewIvars {
            image: RefCell::new(None),
            corners: RefCell::new(None),
            dragging: RefCell::new(None),
            delegate: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    pub fn set_content(&self, image: Option<Retained<NSImage>>, corners: Option<Corners>) {
        *self.ivars().image.borrow_mut() = image;
        *self.ivars().corners.borrow_mut() = corners;
        self.setNeedsDisplay(true);
    }

    pub fn set_delegate(&self, delegate: &AppDelegate) {
        *self.ivars().delegate.borrow_mut() = Some(Weak::new(delegate));
    }

    /// Rect (in view coordinates) the image is drawn into.
    fn image_draw_rect(&self) -> NSRect {
        let bounds = self.bounds();
        let image = self.ivars().image.borrow();
        let Some(image) = image.as_ref() else {
            return NSRect::ZERO;
        };
        let img_size = image.size();
        if img_size.width <= 0.0 || img_size.height <= 0.0 {
            return NSRect::ZERO;
        }
        let inset = 12.0;
        let avail_w = bounds.size.width - inset * 2.0;
        let avail_h = bounds.size.height - inset * 2.0;
        let scale = (avail_w / img_size.width).min(avail_h / img_size.height);
        let draw_w = img_size.width * scale;
        let draw_h = img_size.height * scale;
        NSRect::new(
            NSPoint::new(
                (bounds.size.width - draw_w) / 2.0,
                (bounds.size.height - draw_h) / 2.0,
            ),
            NSSize::new(draw_w, draw_h),
        )
    }

    /// Event point in view coordinates.
    fn event_point(&self, event: &NSEvent) -> NSPoint {
        let win_pt = event.locationInWindow();
        unsafe { self.convertPoint_fromView(win_pt, None) }
    }

    /// Maps normalized Vision coordinates (bottom-left origin) to view coordinates.
    fn view_point_for_normalized(&self, p: CGPoint, draw_rect: NSRect) -> NSPoint {
        NSPoint::new(
            draw_rect.origin.x + p.x * draw_rect.size.width,
            draw_rect.origin.y + p.y * draw_rect.size.height,
        )
    }

    /// Inverse: view -> normalized coordinates (slight clamp beyond edges).
    fn normalized_for_view_point(&self, pt: NSPoint, draw_rect: NSRect) -> CGPoint {
        let nx = (pt.x - draw_rect.origin.x) / draw_rect.size.width;
        let ny = (pt.y - draw_rect.origin.y) / draw_rect.size.height;
        CGPoint {
            x: nx.clamp(-0.05, 1.05),
            y: ny.clamp(-0.05, 1.05),
        }
    }
}

// ---------------------------------------------------------------------------
// AppDelegate: stato, finestra, azioni.
// ---------------------------------------------------------------------------

pub struct AppDelegateIvars {
    window: OnceCell<Retained<NSWindow>>,
    before_view: OnceCell<Retained<DocView>>,
    after_view: OnceCell<Retained<NSImageView>>,
    status: OnceCell<Retained<NSTextField>>,
    save_button: OnceCell<Retained<NSButton>>,
    // Result ready to be saved.
    result_rep: RefCell<Option<Retained<NSBitmapImageRep>>>,
    base_name: RefCell<String>,
    // Source for manual reprocessing.
    source_ci: RefCell<Option<Retained<objc2_core_image::CIImage>>>,
    // Un-rotated output + current rotation (for the rotation buttons).
    orig_pixels: RefCell<Vec<u8>>,
    orig_size: RefCell<(usize, usize)>,
    rotation: RefCell<u32>,
    rotate_left_btn: OnceCell<Retained<NSButton>>,
    rotate_right_btn: OnceCell<Retained<NSButton>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "AppDelegate"]
    #[ivars = AppDelegateIvars]
    pub struct AppDelegate;

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            self.build_ui();
        }
    }

    unsafe impl NSWindowDelegate for AppDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            unsafe { NSApplication::sharedApplication(self.mtm()).terminate(None) };
        }
    }

    impl AppDelegate {
        #[unsafe(method(openDocument:))]
        fn open_document(&self, _sender: &AnyObject) {
            self.open_panel();
        }

        #[unsafe(method(saveDocument:))]
        fn save_document(&self, _sender: &AnyObject) {
            self.save_panel();
        }

        #[unsafe(method(rotateLeft:))]
        fn rotate_left(&self, _sender: &AnyObject) {
            self.rotate_by(270);
        }

        #[unsafe(method(rotateRight:))]
        fn rotate_right(&self, _sender: &AnyObject) {
            self.rotate_by(90);
        }
    }
);

impl AppDelegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(AppDelegateIvars {
            window: OnceCell::new(),
            before_view: OnceCell::new(),
            after_view: OnceCell::new(),
            status: OnceCell::new(),
            save_button: OnceCell::new(),
            result_rep: RefCell::new(None),
            base_name: RefCell::new("document".into()),
            source_ci: RefCell::new(None),
            orig_pixels: RefCell::new(Vec::new()),
            orig_size: RefCell::new((0, 0)),
            rotation: RefCell::new(0),
            rotate_left_btn: OnceCell::new(),
            rotate_right_btn: OnceCell::new(),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn build_ui(&self) {
        let mtm = self.mtm();

        let win_w = 1150.0;
        let win_h = 720.0;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(win_w, win_h)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Aggiusta Documenti"));
        unsafe { window.setContentMinSize(NSSize::new(900.0, 600.0)) };
        window.setDelegate(Some(ProtocolObject::from_ref(self)));

        // Root view with drag & drop.
        let root = RootView::new(mtm);
        root.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(win_w, win_h),
        ));
        unsafe {
            root.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            )
        };
        root.set_delegate(self);
        window.setContentView(Some(&root));

        // Register accepted drag & drop types.
        unsafe {
            root.registerForDraggedTypes(&NSArray::from_slice(&[NSPasteboardTypeFileURL]));
        }

        // ---- layout ----
        let margin = 20.0;
        let bottom_h = 64.0;
        let label_h = 22.0;
        let pane_gap = 16.0;
        let pane_w = (win_w - margin * 2.0 - pane_gap) / 2.0;
        let pane_y = margin + bottom_h;
        let pane_h = win_h - pane_y - margin - label_h - 8.0;

        // Labels.
        let label_before = NSTextField::labelWithString(ns_string!("ORIGINAL"), mtm);
        label_before.setFrame(NSRect::new(
            NSPoint::new(margin, pane_y + pane_h + 6.0),
            NSSize::new(pane_w, label_h),
        ));
        label_before.setTextColor(Some(&NSColor::secondaryLabelColor()));
        label_before.setFont(Some(&NSFont::boldSystemFontOfSize(11.0)));
        label_before.setAlignment(NSTextAlignment::Center);
        unsafe {
            label_before.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewMinYMargin,
            )
        };
        unsafe { root.addSubview(&label_before) };

        let label_after = NSTextField::labelWithString(ns_string!("CORRECTED DOCUMENT"), mtm);
        label_after.setFrame(NSRect::new(
            NSPoint::new(margin + pane_w + pane_gap, pane_y + pane_h + 6.0),
            NSSize::new(pane_w, label_h),
        ));
        label_after.setTextColor(Some(&NSColor::secondaryLabelColor()));
        label_after.setFont(Some(&NSFont::boldSystemFontOfSize(11.0)));
        label_after.setAlignment(NSTextAlignment::Center);
        unsafe {
            label_after.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewMinYMargin
                    | NSAutoresizingMaskOptions::ViewMinXMargin,
            )
        };
        unsafe { root.addSubview(&label_after) };

        // "Before" pane.
        let before = DocView::new(mtm);
        before.setFrame(NSRect::new(
            NSPoint::new(margin, pane_y),
            NSSize::new(pane_w, pane_h),
        ));
        unsafe {
            before.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            )
        };
        before.set_delegate(self);
        unsafe { root.addSubview(&before) };

        // "After" pane.
        let after = NSImageView::new(mtm);
        after.setFrame(NSRect::new(
            NSPoint::new(margin + pane_w + pane_gap, pane_y),
            NSSize::new(pane_w, pane_h),
        ));
        after.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        unsafe {
            after.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable
                    | NSAutoresizingMaskOptions::ViewMinXMargin,
            )
        };
        unsafe { root.addSubview(&after) };

        // ---- bottom bar ----
        let btn_y = margin + 8.0;

        let self_obj: &AnyObject = self;
        let open_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Open image…"),
                Some(self_obj),
                Some(sel!(openDocument:)),
                mtm,
            )
        };
        open_btn.setFrame(NSRect::new(
            NSPoint::new(margin, btn_y),
            NSSize::new(150.0, 32.0),
        ));
        open_btn.setKeyEquivalent(ns_string!("o"));
        unsafe {
            open_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMaxYMargin)
        };
        unsafe { root.addSubview(&open_btn) };

        let save_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Save…"),
                Some(self_obj),
                Some(sel!(saveDocument:)),
                mtm,
            )
        };
        save_btn.setFrame(NSRect::new(
            NSPoint::new(margin + 160.0, btn_y),
            NSSize::new(120.0, 32.0),
        ));
        save_btn.setKeyEquivalent(ns_string!("s"));
        save_btn.setEnabled(false);
        unsafe { save_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMaxYMargin) };
        unsafe { root.addSubview(&save_btn) };

        // Rotation buttons.
        let rot_l = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("↺ 90°"),
                Some(self_obj),
                Some(sel!(rotateLeft:)),
                mtm,
            )
        };
        rot_l.setFrame(NSRect::new(
            NSPoint::new(margin + 292.0, btn_y),
            NSSize::new(80.0, 32.0),
        ));
        rot_l.setEnabled(false);
        unsafe { rot_l.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMaxYMargin) };
        unsafe { root.addSubview(&rot_l) };

        let rot_r = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("↻ 90°"),
                Some(self_obj),
                Some(sel!(rotateRight:)),
                mtm,
            )
        };
        rot_r.setFrame(NSRect::new(
            NSPoint::new(margin + 376.0, btn_y),
            NSSize::new(80.0, 32.0),
        ));
        rot_r.setEnabled(false);
        unsafe { rot_r.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMaxYMargin) };
        unsafe { root.addSubview(&rot_r) };

        // Status / instructions.
        let status = NSTextField::labelWithString(
            ns_string!("Drop a document photo here, or press «Open image…»"),
            mtm,
        );
        status.setFrame(NSRect::new(
            NSPoint::new(margin + 470.0, btn_y + 7.0),
            NSSize::new(win_w - margin * 2.0 - 470.0, 20.0),
        ));
        status.setTextColor(Some(&NSColor::secondaryLabelColor()));
        unsafe {
            status.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewMaxYMargin,
            )
        };
        unsafe { root.addSubview(&status) };

        // Store references.
        let _ = self.ivars().before_view.set(before);
        let _ = self.ivars().after_view.set(after);
        let _ = self.ivars().status.set(status);
        let _ = self.ivars().save_button.set(save_btn);
        let _ = self.ivars().rotate_left_btn.set(rot_l);
        let _ = self.ivars().rotate_right_btn.set(rot_r);

        window.center();
        window.makeKeyAndOrderFront(None);
        let _ = self.ivars().window.set(window);

        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    fn open_panel(&self) {
        let mtm = self.mtm();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setAllowsMultipleSelection(false);
        unsafe {
            panel.setAllowedContentTypes(&NSArray::from_slice(&[
                objc2_uniform_type_identifiers::UTTypeImage,
            ]));
        }
        if panel.runModal() == NSModalResponseOK {
            if let Some(url) = panel.URLs().firstObject() {
                self.process_url(&url);
            }
        }
    }

    fn save_panel(&self) {
        let rep = self.ivars().result_rep.borrow();
        let Some(rep) = rep.as_ref() else {
            return;
        };
        let mtm = self.mtm();
        let panel = NSSavePanel::savePanel(mtm);
        unsafe {
            panel.setAllowedContentTypes(&NSArray::from_slice(&[UTTypePNG, UTTypeJPEG]));
        }
        let base = self.ivars().base_name.borrow().clone();
        panel.setNameFieldStringValue(&NSString::from_str(&format!("{base}-corrected.png")));

        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(url) = panel.URL() else { return };

        match encode_rep_to_file(rep, &url) {
            Ok(()) => self.set_status(&format!(
                "Saved: {}",
                url.path().map(|p| p.to_string()).unwrap_or_default()
            )),
            Err(e) => self.set_status(&format!("Error: {e}")),
        }
    }

    /// Full pipeline for an image URL.
    pub fn process_url(&self, url: &NSURL) {
        self.set_status("Analyzing document…");

        // Base name for saving.
        if let Some(name) = url.lastPathComponent() {
            let stem = name
                .to_string()
                .rsplit_once('.')
                .map(|(s, _)| s.to_string())
                .unwrap_or_else(|| name.to_string());
            *self.ivars().base_name.borrow_mut() = stem;
        }

        match pipeline::process_document(url) {
            Ok((doc, ci_image)) => {
                // Keep the source for manual reprocessing.
                *self.ivars().source_ci.borrow_mut() = Some(ci_image);

                // "Before" preview with edge overlay.
                let before_image = unsafe {
                    NSImage::initWithContentsOfURL(NSImage::alloc(), url)
                };
                if let Some(view) = self.ivars().before_view.get() {
                    view.set_content(before_image, doc.corners);
                }

                let fallback = doc.fallback_full_frame;
                self.show_result(doc);
                if fallback {
                    self.set_status(
                        "Edges not detected: processed the whole frame. You can drag the corners on the left.",
                    );
                } else {
                    self.set_status(
                        "Done — drag the green corners to refine the crop, or save.",
                    );
                }
            }
            Err(err) => {
                self.set_status(&format!("Error: {err}"));
            }
        }
    }

    /// Shows a result in the "after" pane and stores its state.
    fn show_result(&self, doc: pipeline::ProcessedDocument) {
        // Store the un-rotated output and reset rotation.
        *self.ivars().orig_pixels.borrow_mut() = doc.pixels.clone();
        *self.ivars().orig_size.borrow_mut() = (doc.width, doc.height);
        *self.ivars().rotation.borrow_mut() = 0;

        self.display_pixels(&doc.pixels, doc.width, doc.height);
    }

    /// Builds the bitmap rep from pixels and updates view + save state.
    fn display_pixels(&self, pixels: &[u8], width: usize, height: usize) {
        let rep = unsafe { create_bitmap_rep_pub(pixels, width, height) };
        match rep {
            Some(rep) => {
                let size = NSSize::new(width as f64, height as f64);
                let image = NSImage::initWithSize(NSImage::alloc(), size);
                image.addRepresentation(&rep);
                if let Some(view) = self.ivars().after_view.get() {
                    view.setImage(Some(&image));
                }
                *self.ivars().result_rep.borrow_mut() = Some(rep);
                for btn in [
                    self.ivars().save_button.get(),
                    self.ivars().rotate_left_btn.get(),
                    self.ivars().rotate_right_btn.get(),
                ]
                .into_iter()
                .flatten()
                {
                    btn.setEnabled(true);
                }
            }
            None => self.set_status("Error creating the bitmap."),
        }
    }

    /// Reprocess with manually adjusted corners.
    pub fn reprocess_manual(&self, corners: pipeline::Corners) {
        let ci = self.ivars().source_ci.borrow();
        let Some(ci) = ci.as_ref() else { return };
        match pipeline::reprocess_with_corners(ci, &corners) {
            Ok(doc) => {
                let (w, h) = (doc.width, doc.height);
                self.show_result(doc);
                self.set_status(&format!(
                    "Crop updated: {w}×{h} px — drag corners to refine, or save."
                ));
            }
            Err(err) => self.set_status(&format!("Error: {err}")),
        }
    }

    /// Rotates the current output by `deg` degrees clockwise.
    fn rotate_by(&self, deg: u32) {
        if self.ivars().orig_pixels.borrow().is_empty() {
            return;
        }
        let new_rot = (*self.ivars().rotation.borrow() + deg) % 360;
        *self.ivars().rotation.borrow_mut() = new_rot;
        let pixels = self.ivars().orig_pixels.borrow();
        let (w, h) = *self.ivars().orig_size.borrow();
        let (rot, rw, rh) = pipeline::rotate_rgba(&pixels, w, h, new_rot);
        drop(pixels);
        self.display_pixels(&rot, rw, rh);
        self.set_status(&format!("Rotation: {new_rot}° — ready to save."));
    }

    fn set_status(&self, msg: &str) {
        if let Some(status) = self.ivars().status.get() {
            status.setStringValue(&NSString::from_str(msg));
        }
    }
}

/// Crea un NSBitmapImageRep da un buffer RGBA8 (copia i dati nel rep).
pub unsafe fn create_bitmap_rep_pub(
    pixels: &[u8],
    width: usize,
    height: usize,
) -> Option<Retained<NSBitmapImageRep>> {
    use objc2_app_kit::NSDeviceRGBColorSpace;

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (width * 4) as isize,
            32,
        )
    }?;

    unsafe {
        let dst = rep.bitmapData();
        if dst.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), dst, width * height * 4);
    }
    Some(rep)
}

/// Codifica il bitmap rep in PNG o JPEG (in base all'estensione) e scrive su disco.
pub fn encode_rep_to_file(rep: &NSBitmapImageRep, url: &NSURL) -> Result<(), String> {
    let path_str = url
        .path()
        .map(|p| p.to_string())
        .unwrap_or_default()
        .to_lowercase();
    let is_jpeg = path_str.ends_with(".jpg") || path_str.ends_with(".jpeg");

    let data = unsafe {
        if is_jpeg {
            rep.setProperty_withValue(
                NSImageCompressionFactor,
                Some(&NSNumber::numberWithFloat(0.92)),
            );
            rep.representationUsingType_properties(NSBitmapImageFileType::JPEG, &NSDictionary::new())
        } else {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }
    };

    let Some(data) = data else {
        return Err("image encoding failed".into());
    };
    let ok = unsafe { data.writeToURL_atomically(url, true) };
    if ok {
        Ok(())
    } else {
        Err("file write failed".into())
    }
}

// ----------------------------------------------------------------------------
// Menu dell'applicazione.
// ----------------------------------------------------------------------------

pub fn build_main_menu(mtm: MainThreadMarker, delegate: &Retained<AppDelegate>) {
    let app = NSApplication::sharedApplication(mtm);

    let menubar = NSMenu::new(mtm);

    // Application menu.
    let app_item = NSMenuItem::new(mtm);
    menubar.addItem(&app_item);
    let app_menu = NSMenu::new(mtm);

    let process_name = NSProcessInfo::processInfo().processName();
    let quit_title = NSString::from_str(&format!("Quit {}", process_name));
    let quit_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &quit_title,
            Some(sel!(terminate:)),
            ns_string!("q"),
        )
    };
    let app_obj: &AnyObject = &app;
    unsafe { quit_item.setTarget(Some(app_obj)) };
    app_menu.addItem(&quit_item);
    app_item.setSubmenu(Some(&app_menu));

    // File menu.
    let file_item = NSMenuItem::new(mtm);
    menubar.addItem(&file_item);
    let file_menu = NSMenu::new(mtm);
    file_menu.setTitle(ns_string!("File"));

    let open_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("Open image…"),
            Some(sel!(openDocument:)),
            ns_string!("o"),
        )
    };
    let delegate_obj: &AnyObject = &**delegate;
    unsafe { open_item.setTarget(Some(delegate_obj)) };
    file_menu.addItem(&open_item);

    let save_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("Save…"),
            Some(sel!(saveDocument:)),
            ns_string!("s"),
        )
    };
    unsafe { save_item.setTarget(Some(delegate_obj)) };
    file_menu.addItem(&save_item);

    file_item.setSubmenu(Some(&file_menu));

    app.setMainMenu(Some(&menubar));
}
