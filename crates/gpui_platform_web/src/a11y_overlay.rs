//! The accessibility tree as DOM elements laid over the canvas.
//!
//! Browsers build their accessibility trees from the DOM, and a canvas is
//! opaque to them. So each node of GPUI's AccessKit tree gets an invisible
//! element with the equivalent ARIA role, states and bounds. [`A11yTree`]
//! decides what the elements should be; this module applies its edits, reports
//! what assistive technology does to the elements back to GPUI, and keeps DOM
//! focus where GPUI's focus is.
//!
//! ## Pointer input
//!
//! A screen reader exploring by touch finds elements with the browser's hit
//! testing, which skips any with `pointer-events: none`. So the elements that
//! have something to say accept pointers, and the overlay handles their
//! pointer events exactly as the canvas does: positions are the canvas's, and
//! the canvas captures the pointer at once, so a gesture that began on an
//! element does not depend on it. Elements that only group others let
//! pointers through.
//!
//! Assistive technology activates an element with a `click`. An ordinary tap
//! ends in a click too, after pointer events that GPUI has already handled, as
//! does an activation for which the browser simulates a tap. Only a click that
//! no pointer explains becomes an action.
//!
//! ## When it runs
//!
//! No browser API says whether assistive technology is running, and a tree
//! that waits to be asked for cannot be found by the people who need it. So
//! the overlay is always active, and is made cheap instead: a frame only
//! stores its tree, at most one tree per [`UPDATE_INTERVAL_MS`] is compared
//! with the mirror, and only differences touch the DOM. An app that wants none
//! of it can be created with `Application::new_inaccessible`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::A11yCallbacks;
use gpui::accesskit::{Action, ActionRequest, NodeId, TreeId, TreeUpdate};
use wasm_bindgen::prelude::*;

use crate::a11y_tree::{
    A11yTree, Edit, FocusTarget, Frame, Rect, TEXT_CONTROL_ATTRIBUTES, TextControl,
};
use crate::events::EventListenerHandle;
use crate::window::WebWindowInner;

/// The least time between two updates of the overlay. Below what a screen
/// reader user can notice, and far above a frame.
const UPDATE_INTERVAL_MS: f64 = 100.;

/// How long a field may wait for a software keyboard before the text control
/// moves onto it regardless. See [`text_control_bounds`].
const KEYBOARD_OPEN_TIMEOUT_MS: f64 = 1000.;

/// How long after a pointer is released its click may still arrive.
const POINTER_CLICK_DELAY_MS: f64 = 500.;

/// How long a click waits for its element to scroll into view. A frame that
/// comes later was drawn for something else.
const SCROLL_TIMEOUT_MS: f64 = 1000.;

/// Names the node an element mirrors, in hexadecimal.
const NODE_ATTRIBUTE: &str = "data-gpui-node";

pub(crate) struct A11yOverlay {
    callbacks: A11yCallbacks,
    document: web_sys::Document,
    root: web_sys::HtmlElement,
    root_id: Cell<NodeId>,
    /// The canvas size the overlay was last laid out for.
    size: Cell<(f64, f64)>,
    tree: RefCell<A11yTree>,
    elements: RefCell<HashMap<NodeId, MirrorElement>>,
    /// The latest tree that has not been compared with the mirror.
    pending: RefCell<Option<TreeUpdate>>,
    timer: Cell<Option<i32>>,
    last_update: Cell<f64>,
    update_callback: Closure<dyn FnMut()>,
    click_callback: Closure<dyn FnMut(web_sys::Event)>,
    /// The focus target last applied, and when it was first wanted.
    applied_focus: RefCell<Option<FocusTarget>>,
    focus_since: Cell<f64>,
    /// Set while the overlay moves DOM focus itself.
    moving_focus: Cell<bool>,
    pointer: Cell<PointerUse>,
    /// A click waiting for the frame that brings its element on screen, and
    /// since when.
    click_after_scroll: Cell<Option<(NodeId, f64)>>,
}

/// What a click that arrives now would come from.
#[derive(Clone, Copy)]
enum PointerUse {
    /// Not from a pointer.
    None,
    Down,
    /// Released at this time, with its click still to come.
    Released(f64),
}

struct MirrorElement {
    element: web_sys::HtmlElement,
    text: Option<web_sys::Text>,
}

impl A11yOverlay {
    /// Lays an empty overlay over the canvas and activates accessibility.
    pub(crate) fn new(
        window: &Rc<WebWindowInner>,
        callbacks: A11yCallbacks,
    ) -> anyhow::Result<Rc<Self>> {
        let failed = |error: JsValue| anyhow::anyhow!("{error:?}");
        let document = window
            .browser_window
            .document()
            .ok_or_else(|| anyhow::anyhow!("No `document` found on window"))?;
        let body = document
            .body()
            .ok_or_else(|| anyhow::anyhow!("No `body` found on document"))?;
        let root: web_sys::HtmlElement = document
            .create_element("div")
            .map_err(failed)?
            .unchecked_into();
        set_styles(
            &root,
            &[
                ("position", "absolute"),
                ("top", "0"),
                ("left", "0"),
                // Neither visible nor scrollable, not even by a script or a
                // screen reader revealing an element past the edge.
                ("overflow", "clip"),
                ("contain", "strict"),
                ("opacity", "0"),
                ("outline", "none"),
                ("pointer-events", "none"),
                ("touch-action", "none"),
                ("user-select", "none"),
                ("-webkit-user-select", "none"),
                ("-webkit-touch-callout", "none"),
                ("font-family", "sans-serif"),
                ("line-height", "1"),
            ],
        );
        root.set_tab_index(-1);
        body.append_child(&root).map_err(failed)?;
        window
            .canvas
            .set_attribute("aria-hidden", "true")
            .map_err(failed)?;

        let update_callback = Closure::new({
            let window = Rc::downgrade(window);
            move || {
                if let Some(window) = window.upgrade()
                    && let Some(overlay) = window.a11y_overlay()
                {
                    overlay.timer.set(None);
                    overlay.flush(&window);
                }
            }
        });
        let click_callback = Closure::new({
            let window = Rc::downgrade(window);
            move |event: web_sys::Event| {
                if let Some(window) = window.upgrade()
                    && let Some(overlay) = window.a11y_overlay()
                {
                    overlay.clicked(&window, &event);
                }
            }
        });

        // GPUI redraws once this returns and sends the complete tree then.
        (callbacks.activation)();
        Ok(Rc::new(Self {
            callbacks,
            document,
            root,
            root_id: Cell::new(NodeId(0)),
            size: Cell::default(),
            tree: RefCell::default(),
            elements: RefCell::default(),
            pending: RefCell::new(None),
            timer: Cell::new(None),
            last_update: Cell::new(0.),
            update_callback,
            click_callback,
            applied_focus: RefCell::new(None),
            focus_since: Cell::new(0.),
            moving_focus: Cell::new(false),
            pointer: Cell::new(PointerUse::None),
            click_after_scroll: Cell::new(None),
        }))
    }

    pub(crate) fn contains(&self, target: &web_sys::EventTarget) -> bool {
        target
            .dyn_ref::<web_sys::Node>()
            .is_some_and(|node| self.root.contains(Some(node)))
    }

    /// Whether a click comes from a pointer whose events were handled.
    fn click_is_from_pointer(&self) -> bool {
        match self.pointer.get() {
            PointerUse::None => false,
            PointerUse::Down => true,
            PointerUse::Released(at) => {
                self.pointer.set(PointerUse::None);
                (0. ..POINTER_CLICK_DELAY_MS).contains(&(js_sys::Date::now() - at))
            }
        }
    }

    pub(crate) fn event_target(&self) -> &web_sys::EventTarget {
        self.root.as_ref()
    }

    /// Takes a frame's tree. Comparing it waits for the next task, or for the
    /// rest of the interval since the last update.
    pub(crate) fn receive(&self, window: &WebWindowInner, update: TreeUpdate) {
        *self.pending.borrow_mut() = Some(update);
        self.schedule(window);
        if let Some((id, since)) = self.click_after_scroll.take()
            && js_sys::Date::now() - since < SCROLL_TIMEOUT_MS
        {
            self.request(id, Action::Click);
        }
    }

    fn schedule(&self, window: &WebWindowInner) {
        if self.timer.get().is_some() {
            return;
        }
        let elapsed = js_sys::Date::now() - self.last_update.get();
        // The clock can be set back.
        let delay = if elapsed < 0. {
            0.
        } else {
            (UPDATE_INTERVAL_MS - elapsed).max(0.)
        };
        self.timer.set(
            window
                .browser_window
                .set_timeout_with_callback_and_timeout_and_arguments_0(
                    self.update_callback.as_ref().unchecked_ref(),
                    delay.ceil() as i32,
                )
                .ok(),
        );
    }

    fn flush(&self, window: &Rc<WebWindowInner>) {
        self.last_update.set(js_sys::Date::now());
        let settled = self.tree.borrow_mut().settle();
        self.apply(&settled);

        let pending = self.pending.borrow_mut().take();
        if let Some(update) = pending {
            let (size, scale_factor) = {
                let state = window.state.borrow();
                (state.bounds.size, state.scale_factor)
            };
            let size = (f32::from(size.width) as f64, f32::from(size.height) as f64);
            if self.size.replace(size) != size {
                self.fit(window, size);
            }
            let root = update
                .tree
                .as_ref()
                .map_or(self.root_id.get(), |tree| tree.root);
            self.root_id.set(root);
            let frame = Frame {
                nodes: update.nodes,
                root,
                focus: update.focus,
                scale_factor: scale_factor as f64,
                size,
                text_input: text_input_bounds(window),
            };
            let edits = self.tree.borrow_mut().update(frame);
            self.apply(&edits);
        }
        self.sync_focus(window);
        if self.tree.borrow().is_unsettled() {
            self.schedule(window);
        }
    }

    /// Lays the overlay exactly over the canvas.
    fn fit(&self, window: &WebWindowInner, size: (f64, f64)) {
        set_bounds(
            &self.root,
            &Rect {
                x: window.canvas.offset_left() as f64,
                y: window.canvas.offset_top() as f64,
                width: size.0,
                height: size.1,
            },
        );
    }

    fn apply(&self, edits: &[Edit]) {
        let mut elements = self.elements.borrow_mut();
        for edit in edits {
            if let Err(error) = self.apply_edit(&mut elements, edit) {
                log::warn!("Failed to update the accessibility overlay: {error:?}");
            }
        }
    }

    fn element(
        &self,
        elements: &HashMap<NodeId, MirrorElement>,
        id: NodeId,
    ) -> Option<web_sys::HtmlElement> {
        if id == self.root_id.get() {
            return Some(self.root.clone());
        }
        Some(elements.get(&id)?.element.clone())
    }

    fn apply_edit(
        &self,
        elements: &mut HashMap<NodeId, MirrorElement>,
        edit: &Edit,
    ) -> Result<(), JsValue> {
        match edit {
            Edit::Create(id) => {
                let element: web_sys::HtmlElement =
                    self.document.create_element("div")?.unchecked_into();
                element.set_attribute(NODE_ATTRIBUTE, &format!("{:x}", id.0))?;
                set_styles(
                    &element,
                    &[
                        ("position", "absolute"),
                        ("pointer-events", "none"),
                        ("outline", "none"),
                        ("white-space", "pre-wrap"),
                        ("overflow-wrap", "anywhere"),
                    ],
                );
                elements.insert(
                    *id,
                    MirrorElement {
                        element,
                        text: None,
                    },
                );
            }
            Edit::Mount { id, parent, before } => {
                let before = before.and_then(|before| self.element(elements, before));
                if let (Some(child), Some(parent)) =
                    (self.element(elements, *id), self.element(elements, *parent))
                {
                    parent.insert_before(&child, before.as_ref().map(AsRef::as_ref))?;
                }
            }
            Edit::Remove(id) => {
                if let Some(removed) = elements.remove(id) {
                    removed.element.remove();
                }
            }
            Edit::SetAttribute(id, name, value) => {
                if let Some(element) = self.element(elements, *id) {
                    element.set_attribute(name, value)?;
                }
            }
            Edit::RemoveAttribute(id, name) => {
                if let Some(element) = self.element(elements, *id) {
                    element.remove_attribute(name)?;
                }
            }
            Edit::SetText(id, value) => {
                let Some(mirror) = elements.get_mut(id) else {
                    return Ok(());
                };
                match &mirror.text {
                    Some(text) => text.set_data(value),
                    None => {
                        let text = self.document.create_text_node(value);
                        let first = mirror.element.first_child();
                        mirror.element.insert_before(&text, first.as_ref())?;
                        mirror.text = Some(text);
                    }
                }
            }
            Edit::SetBounds(id, bounds) => {
                if let Some(element) = self.element(elements, *id) {
                    set_bounds(&element, bounds);
                }
            }
            Edit::SetFontSize(id, size) => {
                if let Some(element) = self.element(elements, *id) {
                    set_styles(&element, &[("font-size", &format!("{size}px"))]);
                }
            }
            Edit::SetTouchable(id, touchable) => {
                if let Some(element) = self.element(elements, *id) {
                    let value = if *touchable { "auto" } else { "none" };
                    set_styles(&element, &[("pointer-events", value)]);
                }
            }
            // The listener goes on the element itself, because its presence is
            // how a browser tells assistive technology what can be activated.
            Edit::SetClickable(id, clickable) => {
                if let Some(element) = self.element(elements, *id) {
                    let callback = self.click_callback.as_ref().unchecked_ref();
                    if *clickable {
                        element.add_event_listener_with_callback("click", callback)?;
                    } else {
                        element.remove_event_listener_with_callback("click", callback)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn request(&self, target_node: NodeId, action: Action) {
        (self.callbacks.action)(ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node,
            data: None,
        });
    }

    fn clicked(&self, window: &Rc<WebWindowInner>, event: &web_sys::Event) {
        // The innermost clickable element is the one that was activated.
        event.stop_propagation();
        if self.click_is_from_pointer() {
            return;
        }
        let Some(id) = event.current_target().as_ref().and_then(node_of) else {
            return;
        };
        // A browser opens the software keyboard only during the event that
        // asked for it, and GPUI acts on the request after this one.
        let begins_text_entry = self.tree.borrow().begins_text_entry(id);
        if begins_text_entry {
            window.show_virtual_keyboard();
        }
        if let Some(element) = self.element(&self.elements.borrow(), id)
            && self.scroll_into_view(window, &element)
        {
            // GPUI clicks where the element is in its latest frame.
            self.click_after_scroll.set(Some((id, js_sys::Date::now())));
        } else {
            self.request(id, Action::Click);
        }
    }

    /// Scrolls an element whose centre is off screen to the middle, and
    /// returns whether it was. Screen readers step through such elements too,
    /// and GPUI's response to a click is one at the element's centre.
    fn scroll_into_view(&self, window: &WebWindowInner, element: &web_sys::Element) -> bool {
        let bounds = element.get_bounding_client_rect();
        let canvas = window.canvas.get_bounding_client_rect();
        let x = bounds.left() + bounds.width() / 2. - canvas.left();
        let y = bounds.top() + bounds.height() / 2. - canvas.top();
        let (width, height) = (canvas.width(), canvas.height());
        let off_x = !(0. ..width).contains(&x);
        let off_y = !(0. ..height).contains(&y);
        if !off_x && !off_y {
            return false;
        }
        let point_at = |x: f64, y: f64| gpui::point(gpui::px(x as f32), gpui::px(y as f32));
        window.scroll_content(
            point_at(if off_x { width / 2. } else { x }, height / 2.),
            point_at(
                if off_x { width / 2. - x } else { 0. },
                if off_y { height / 2. - y } else { 0. },
            ),
        );
        true
    }

    /// Handles an arrow key on a slider or stepper as an adjustment, which is
    /// how browsers deliver a screen reader's "increase" and "decrease".
    /// Returns whether it was one.
    pub(crate) fn adjust(&self, event: &web_sys::KeyboardEvent) -> bool {
        let action = match event.key().as_str() {
            "ArrowUp" | "ArrowRight" => Action::Increment,
            "ArrowDown" | "ArrowLeft" => Action::Decrement,
            _ => return false,
        };
        let Some(id) = event.target().as_ref().and_then(node_of) else {
            return false;
        };
        if !self.tree.borrow().supports(id, action) {
            return false;
        }
        event.prevent_default();
        self.request(id, action);
        true
    }

    /// Follows assistive technology that moved DOM focus itself.
    fn focused(&self, event: &web_sys::Event) {
        if self.moving_focus.get() {
            return;
        }
        let Some(id) = event.target().as_ref().and_then(node_of) else {
            return;
        };
        let tree = self.tree.borrow();
        if tree.is_focused(id) {
            return;
        }
        for action in [Action::Focus, Action::ScrollIntoView] {
            if tree.supports(id, action) {
                self.request(id, action);
            }
        }
    }

    /// Gives DOM focus to the overlay if it, rather than the text control,
    /// should receive keys. Returns whether it should.
    pub(crate) fn focus_key_receiver(&self, window: &WebWindowInner) -> bool {
        let Some(FocusTarget::Node(id)) = self.tree.borrow().focus().cloned() else {
            return false;
        };
        self.move_focus(window, id);
        true
    }

    fn move_focus(&self, window: &WebWindowInner, id: NodeId) {
        let Some(element) = self.element(&self.elements.borrow(), id) else {
            return;
        };
        let options = web_sys::FocusOptions::new();
        options.set_prevent_scroll(true);
        self.moving_focus.set(true);
        let suppressed = window.suppress_focus_status_events.replace(true);
        if let Err(error) = element.focus_with_options(&options) {
            log::warn!("Failed to focus an accessibility element: {error:?}");
        }
        window.suppress_focus_status_events.set(suppressed);
        self.moving_focus.set(false);
    }

    /// Puts DOM focus where GPUI's focus is, which is what moves a screen
    /// reader there. Keys reach GPUI from either place.
    fn sync_focus(&self, window: &Rc<WebWindowInner>) {
        let Some(target) = self.tree.borrow().focus().cloned() else {
            return;
        };
        let now = js_sys::Date::now();
        let moved = match (&*self.applied_focus.borrow(), &target) {
            (Some(FocusTarget::Node(old)), FocusTarget::Node(new)) => old != new,
            (Some(FocusTarget::TextControl(_)), FocusTarget::TextControl(_)) => false,
            _ => true,
        };
        if moved {
            self.focus_since.set(now);
        }

        // Something else on the page may be in use.
        let active = self.document.active_element();
        let in_overlay = active
            .as_ref()
            .is_some_and(|active| self.root.contains(Some(active)));
        let on_control = window.ime_mirror.is_focused();
        let elsewhere =
            !in_overlay && !on_control && active.is_some_and(|active| active.tag_name() != "BODY");

        match &target {
            // A keyboard was asked for, so a field is about to take focus:
            // moving DOM focus would send the keyboard away again.
            FocusTarget::Node(_)
                if window.touch_input
                    && on_control
                    && window.ime_mirror.virtual_keyboard_enabled() =>
            {
                return;
            }
            FocusTarget::Node(id) => {
                // Within the overlay, assistive technology may have moved on.
                if !elsewhere && (moved || !in_overlay) {
                    self.move_focus(window, *id);
                }
                window.ime_mirror.present_as_field(None);
            }
            FocusTarget::TextControl(control) => {
                let waited = now - self.focus_since.get();
                let bounds = text_control_bounds(window, control, waited);
                window.ime_mirror.present_as_field(Some((control, bounds)));
                if !elsewhere && !on_control {
                    let suppressed = window.suppress_focus_status_events.replace(true);
                    window.ime_mirror.focus();
                    window.suppress_focus_status_events.set(suppressed);
                }
            }
        }
        *self.applied_focus.borrow_mut() = Some(target);
    }

    /// Takes the overlay off the page.
    pub(crate) fn remove(&self, browser_window: &web_sys::Window) {
        if let Some(timer) = self.timer.take() {
            browser_window.clear_timeout_with_handle(timer);
        }
        self.root.remove();
    }
}

/// Listens on the overlay for what the canvas and the text control would have
/// received without it, and for assistive technology moving focus.
pub(crate) fn register_listeners(
    window: &Rc<WebWindowInner>,
    overlay: &Rc<A11yOverlay>,
) -> Vec<EventListenerHandle> {
    let target = overlay.event_target();
    let mut handles = window.register_pointer_listeners(target);
    handles.extend([
        window.register_key_down(target),
        window.register_key_up(target),
        window.register_paste(target),
        EventListenerHandle::add(target, "focusin", {
            let overlay = Rc::downgrade(overlay);
            move |event: JsValue| {
                if let Some(overlay) = overlay.upgrade() {
                    overlay.focused(event.unchecked_ref());
                }
            }
        }),
    ]);
    // The text control can take focus without a frame following.
    handles.push(EventListenerHandle::add(
        window.ime_mirror.event_target(),
        "focus",
        {
            let window = Rc::downgrade(window);
            move |_| {
                if let Some(window) = window.upgrade()
                    && let Some(overlay) = window.a11y_overlay()
                {
                    overlay.schedule(&window);
                }
            }
        },
    ));
    // Once captured, a pointer's later events go to the canvas.
    for target in [target, window.canvas.as_ref()] {
        for event_name in ["pointerdown", "pointerup", "pointercancel"] {
            let overlay = Rc::downgrade(overlay);
            handles.push(EventListenerHandle::add(target, event_name, move |_| {
                if let Some(overlay) = overlay.upgrade() {
                    overlay.pointer.set(match event_name {
                        "pointerdown" => PointerUse::Down,
                        "pointerup" => PointerUse::Released(js_sys::Date::now()),
                        _ => PointerUse::None,
                    });
                }
            }));
        }
    }
    handles
}

/// The bounds of the focused element that takes typing.
fn text_input_bounds(window: &WebWindowInner) -> Option<Rect> {
    window
        .with_input_handler(|handler| {
            handler.query_accepts_focused_text_input().then(|| {
                let bounds = handler.element_bounds().unwrap_or_default();
                Rect {
                    x: f32::from(bounds.origin.x) as f64,
                    y: f32::from(bounds.origin.y) as f64,
                    width: f32::from(bounds.size.width) as f64,
                    height: f32::from(bounds.size.height) as f64,
                }
            })
        })
        .flatten()
}

/// Where the text control goes while it stands in for a field, or `None` to
/// keep it out of the way in the corner.
///
/// Browsers pan the page to uncover a focused control that an opening keyboard
/// would hide, though GPUI already moves the field itself. So the control only
/// ever covers the part of the field that is visible, and waits in the corner
/// while a keyboard may still be about to open.
fn text_control_bounds(
    window: &WebWindowInner,
    control: &TextControl,
    waited_ms: f64,
) -> Option<Rect> {
    let viewport = window.viewport.borrow();
    if window.touch_input
        && window.ime_mirror.virtual_keyboard_enabled()
        && waited_ms < KEYBOARD_OPEN_TIMEOUT_MS
        && viewport
            .keyboard_height(&window.browser_window)
            .is_none_or(|height| height < 1.)
    {
        return None;
    }
    let visible = viewport.visible_bounds;
    control
        .bounds
        .intersection(&Rect {
            x: f32::from(visible.origin.x) as f64,
            y: f32::from(visible.origin.y) as f64,
            width: f32::from(visible.size.width) as f64,
            height: f32::from(visible.size.height) as f64,
        })
        .map(|bounds| Rect {
            x: bounds.x + window.canvas.offset_left() as f64,
            y: bounds.y + window.canvas.offset_top() as f64,
            ..bounds
        })
}

fn node_of(target: &web_sys::EventTarget) -> Option<NodeId> {
    let element = target.dyn_ref::<web_sys::Element>()?;
    let id = element.get_attribute(NODE_ATTRIBUTE)?;
    Some(NodeId(u64::from_str_radix(&id, 16).ok()?))
}

/// Sets styles one property at a time, which a page's `style-src` policy
/// always allows.
pub(crate) fn set_styles(element: &web_sys::HtmlElement, styles: &[(&str, &str)]) {
    let style = element.style();
    for (property, value) in styles {
        if let Err(error) = style.set_property(property, value) {
            log::warn!("Failed to set {property}: {error:?}");
        }
    }
}

pub(crate) fn set_bounds(element: &web_sys::HtmlElement, bounds: &Rect) {
    set_styles(
        element,
        &[
            ("left", &format!("{}px", bounds.x)),
            ("top", &format!("{}px", bounds.y)),
            ("width", &format!("{}px", bounds.width)),
            ("height", &format!("{}px", bounds.height)),
        ],
    );
}

/// Applies the attributes in `wanted`, clearing any other a field can have.
pub(crate) fn set_field_attributes(element: &web_sys::Element, wanted: &[(&'static str, String)]) {
    for name in TEXT_CONTROL_ATTRIBUTES {
        let result = match wanted.iter().find(|(candidate, _)| *candidate == name) {
            Some((_, value)) => element.set_attribute(name, value),
            None => element.remove_attribute(name),
        };
        if let Err(error) = result {
            log::warn!("Failed to describe the text control: {error:?}");
        }
    }
}
