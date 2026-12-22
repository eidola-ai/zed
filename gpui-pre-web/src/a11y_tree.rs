//! Turns AccessKit trees into the edits that keep a DOM mirror of them.
//!
//! [`A11yTree::update`] compares each complete tree GPUI produces with the
//! previous one and returns only the [`Edit`]s between them. A node keeps its
//! element for as long as its id is in the tree, so assistive technology does
//! not lose its place, and an unchanged tree yields no edits at all. Nothing
//! here touches the DOM (`a11y_overlay` applies the edits), so all of it runs
//! and is tested natively.
//!
//! ## From an AccessKit node to an element
//!
//! - **Roles.** ARIA gives some roles, such as `button`, no children. GPUI
//!   allows any nesting, so an [atomic](RoleKind::Atomic) node's text becomes
//!   its name, and every other node inside it is mounted beside it instead,
//!   where assistive technology can still reach it.
//! - **Text.** Screen readers on phones move between pieces of text and
//!   controls. They only announce a container's `aria-label` in passing, and
//!   not all of them do. So a container that would otherwise have nothing
//!   inside carries its label as text.
//! - **Live regions** announce text that changes inside them, not text they
//!   are inserted with. A live region that appears is therefore mounted empty
//!   and filled by the next [`A11yTree::settle`].
//! - **The edited field.** The browser's own text control (`ime_mirror`)
//!   stands in for the field being edited. That field's element becomes a bare
//!   group which owns the control, so the field is announced once.

use std::collections::{HashMap, HashSet};

use gpui::accesskit::{Action, AriaCurrent, HasPopup, Invalid, Live, Node, NodeId, Role, Toggled};

/// The DOM id of the browser text control `ime_mirror` owns.
pub(crate) const TEXT_CONTROL_ID: &str = "gpui-text-control";

/// A rectangle in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl Rect {
    fn contains(&self, other: &Rect) -> bool {
        // Half a pixel absorbs rounding between logical and device pixels.
        const SLOP: f64 = 0.5;
        other.x >= self.x - SLOP
            && other.y >= self.y - SLOP
            && other.x + other.width <= self.x + self.width + SLOP
            && other.y + other.height <= self.y + self.height + SLOP
    }

    pub(crate) fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = (self.x + self.width).min(other.x + other.width) - x;
        let height = (self.y + self.height).min(other.y + other.height) - y;
        (width >= 1. && height >= 1.).then_some(Rect {
            x,
            y,
            width,
            height,
        })
    }
}

/// One change to the mirror. Edits are applied in order.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Edit {
    /// Creates the element of a node, detached until its [`Edit::Mount`].
    Create(NodeId),
    /// Inserts an element in `parent`, before `before` or else at the end.
    /// Also moves an element that is already mounted.
    Mount {
        id: NodeId,
        parent: NodeId,
        before: Option<NodeId>,
    },
    /// Removes an element. Its descendants are removed or moved by their own
    /// edits.
    Remove(NodeId),
    SetAttribute(NodeId, &'static str, String),
    RemoveAttribute(NodeId, &'static str),
    /// Sets the element's own text, which precedes its child elements.
    SetText(NodeId, String),
    /// The element's bounds, relative to its parent element.
    SetBounds(NodeId, Rect),
    SetFontSize(NodeId, f64),
    /// Whether the element reports clicks.
    SetClickable(NodeId, bool),
    /// Whether the element can be found by touching it.
    SetTouchable(NodeId, bool),
}

/// The complete tree of one frame.
pub(crate) struct Frame {
    pub(crate) nodes: Vec<(NodeId, Node)>,
    pub(crate) root: NodeId,
    pub(crate) focus: NodeId,
    /// Device pixels per CSS pixel: AccessKit bounds are in device pixels.
    pub(crate) scale_factor: f64,
    pub(crate) size: (f64, f64),
    /// The bounds of the element receiving text input, if there is one.
    pub(crate) text_input: Option<Rect>,
}

/// What must hold DOM focus.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FocusTarget {
    /// The element of a node.
    Node(NodeId),
    /// The browser's text control, standing in for a field.
    TextControl(TextControl),
}

/// How the text control presents itself while it stands in for a field.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TextControl {
    pub(crate) attributes: Vec<(&'static str, String)>,
    /// The field's bounds relative to the canvas.
    pub(crate) bounds: Rect,
}

/// The attributes [`TextControl::attributes`] may contain.
pub(crate) const TEXT_CONTROL_ATTRIBUTES: [&str; 5] = [
    "aria-label",
    "aria-description",
    "aria-placeholder",
    "aria-invalid",
    "aria-activedescendant",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum RoleKind {
    /// Read as plain text; no ARIA role applies.
    Text,
    /// A control or image that is one item to assistive technology.
    Atomic,
    /// A field text is typed into. Atomic, with its value as its text.
    TextField,
    /// Structure whose label names it, and which is navigated into.
    Container,
    /// A row or similar item: read as its own text, then navigated into.
    Item,
    /// Announced when its text changes. Read like an item.
    Live,
    /// Layout detail with no meaning of its own.
    Transparent,
}

fn role_kind(role: Role) -> (RoleKind, Option<&'static str>) {
    use RoleKind::*;
    match role {
        Role::Label => (Text, None),

        Role::Button | Role::DefaultButton | Role::DisclosureTriangle | Role::ColorWell => {
            (Atomic, Some("button"))
        }
        Role::CheckBox => (Atomic, Some("checkbox")),
        Role::Switch => (Atomic, Some("switch")),
        Role::RadioButton => (Atomic, Some("radio")),
        Role::Link => (Atomic, Some("link")),
        Role::Tab => (Atomic, Some("tab")),
        Role::MenuItem => (Atomic, Some("menuitem")),
        Role::MenuItemCheckBox => (Atomic, Some("menuitemcheckbox")),
        Role::MenuItemRadio => (Atomic, Some("menuitemradio")),
        Role::ListBoxOption | Role::MenuListOption => (Atomic, Some("option")),
        Role::ComboBox => (Atomic, Some("combobox")),
        Role::Slider => (Atomic, Some("slider")),
        Role::SpinButton => (Atomic, Some("spinbutton")),
        Role::ProgressIndicator => (Atomic, Some("progressbar")),
        Role::Meter => (Atomic, Some("meter")),
        Role::ScrollBar => (Atomic, Some("scrollbar")),
        Role::Splitter => (Atomic, Some("separator")),
        Role::Image | Role::Canvas | Role::SvgRoot | Role::GraphicsSymbol => (Atomic, Some("img")),
        Role::Math => (Atomic, Some("math")),

        Role::TextInput
        | Role::MultilineTextInput
        | Role::DateInput
        | Role::DateTimeInput
        | Role::WeekInput
        | Role::MonthInput
        | Role::TimeInput
        | Role::EmailInput
        | Role::NumberInput
        | Role::PasswordInput
        | Role::PhoneNumberInput
        | Role::UrlInput
        | Role::EditableComboBox => (TextField, Some("textbox")),
        Role::SearchInput => (TextField, Some("searchbox")),

        Role::ListItem => (Item, Some("listitem")),
        Role::Article | Role::Comment => (Item, Some("article")),
        Role::TreeItem => (Item, Some("treeitem")),
        Role::Cell | Role::LayoutTableCell => (Item, Some("cell")),
        Role::GridCell => (Item, Some("gridcell")),
        Role::RowHeader => (Item, Some("rowheader")),
        Role::ColumnHeader => (Item, Some("columnheader")),
        Role::Heading => (Item, Some("heading")),
        Role::Paragraph => (Item, Some("paragraph")),
        Role::Blockquote => (Item, Some("blockquote")),
        Role::Code => (Item, Some("code")),
        Role::Term => (Item, Some("term")),
        Role::Definition => (Item, Some("definition")),
        Role::Caption | Role::FigureCaption | Role::Legend => (Item, Some("caption")),
        Role::Time => (Item, Some("time")),
        Role::Tooltip => (Item, Some("tooltip")),

        Role::Alert => (Live, Some("alert")),
        Role::Status => (Live, Some("status")),
        Role::Log => (Live, Some("log")),
        Role::Marquee => (Live, Some("marquee")),
        Role::Timer => (Live, Some("timer")),

        Role::List | Role::DescriptionList => (Container, Some("list")),
        Role::ListBox | Role::MenuListPopup => (Container, Some("listbox")),
        Role::Menu => (Container, Some("menu")),
        Role::MenuBar => (Container, Some("menubar")),
        Role::TabList => (Container, Some("tablist")),
        Role::TabPanel => (Container, Some("tabpanel")),
        Role::RadioGroup => (Container, Some("radiogroup")),
        Role::Toolbar => (Container, Some("toolbar")),
        Role::Tree => (Container, Some("tree")),
        Role::TreeGrid => (Container, Some("treegrid")),
        Role::Grid | Role::ListGrid => (Container, Some("grid")),
        Role::Table | Role::LayoutTable => (Container, Some("table")),
        Role::Row | Role::LayoutTableRow => (Container, Some("row")),
        Role::RowGroup => (Container, Some("rowgroup")),
        Role::Dialog => (Container, Some("dialog")),
        Role::AlertDialog => (Container, Some("alertdialog")),
        Role::Feed => (Container, Some("feed")),
        Role::Figure => (Container, Some("figure")),
        Role::Document | Role::RootWebArea | Role::PdfRoot => (Container, Some("document")),
        Role::Application => (Container, Some("application")),
        Role::Main => (Container, Some("main")),
        Role::Navigation => (Container, Some("navigation")),
        Role::Complementary => (Container, Some("complementary")),
        Role::Banner => (Container, Some("banner")),
        Role::ContentInfo => (Container, Some("contentinfo")),
        Role::Region => (Container, Some("region")),
        Role::Search => (Container, Some("search")),
        Role::Form => (Container, Some("form")),
        Role::Note => (Container, Some("note")),

        // The runs of an editor's text, which the field's value already holds.
        Role::TextRun | Role::Caret | Role::LineBreak | Role::ListMarker => (Transparent, None),
        Role::GenericContainer | Role::Unknown | Role::Pane | Role::ScrollView => {
            (Transparent, None)
        }

        _ => (Container, Some("group")),
    }
}

fn is_text_field(role: Role) -> bool {
    role_kind(role).0 == RoleKind::TextField
}

/// What one element should be.
#[derive(Clone, Debug, Default, PartialEq)]
struct Element {
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    attributes: Vec<(&'static str, String)>,
    text: String,
    font_size: f64,
    /// Relative to the canvas.
    bounds: Rect,
    clickable: bool,
    touchable: bool,
    live: bool,
}

/// The mirror's current contents. See the [module docs](self).
#[derive(Default)]
pub(crate) struct A11yTree {
    elements: HashMap<NodeId, Element>,
    /// The nodes the mirror was last built from, to recognize a frame that
    /// changed nothing.
    source: Option<Frame>,
    focus: Option<FocusTarget>,
    /// Live regions mounted without their text.
    unsettled: Vec<NodeId>,
}

impl A11yTree {
    /// Brings the mirror up to `frame`. The root's element exists throughout
    /// and is never created, mounted or removed.
    pub(crate) fn update(&mut self, frame: Frame) -> Vec<Edit> {
        let mut edits = Vec::new();
        if self.source.as_ref().is_some_and(|source| {
            source.focus == frame.focus
                && source.scale_factor == frame.scale_factor
                && source.size == frame.size
                && source.text_input == frame.text_input
                && source.nodes == frame.nodes
        }) {
            return edits;
        }

        let Some(mut next) = Builder::build(&frame) else {
            return edits;
        };
        let first = self.source.is_none();
        self.unsettled.retain(|id| next.elements.contains_key(id));

        for id in &next.order {
            if *id != frame.root && !self.elements.contains_key(id) {
                edits.push(Edit::Create(*id));
                if !first && next.elements[id].live && !next.elements[id].text.is_empty() {
                    self.unsettled.push(*id);
                }
            }
        }

        // Place the survivors before removing anything: a survivor may sit
        // inside an element that is about to go.
        for id in &next.order {
            self.place_children(*id, &next.elements, &mut edits);
        }
        for id in self.elements.keys() {
            if !next.elements.contains_key(id) {
                edits.push(Edit::Remove(*id));
            }
        }

        let default = Element::default();
        for id in &next.order {
            let new = &next.elements[id];
            let old = self.elements.get(id).unwrap_or(&default);
            if new.attributes != old.attributes {
                for (name, value) in &new.attributes {
                    if attribute(&old.attributes, name) != Some(value) {
                        edits.push(Edit::SetAttribute(*id, name, value.clone()));
                    }
                }
                for (name, _) in &old.attributes {
                    if attribute(&new.attributes, name).is_none() {
                        edits.push(Edit::RemoveAttribute(*id, name));
                    }
                }
            }
            if new.clickable != old.clickable {
                edits.push(Edit::SetClickable(*id, new.clickable));
            }
            if new.touchable != old.touchable {
                edits.push(Edit::SetTouchable(*id, new.touchable));
            }
            if new.text != old.text && !self.unsettled.contains(id) {
                edits.push(Edit::SetText(*id, new.text.clone()));
            }
            if new.font_size != old.font_size {
                edits.push(Edit::SetFontSize(*id, new.font_size));
            }
            if *id != frame.root {
                let bounds = relative_bounds(new, &next.elements);
                if !self.elements.contains_key(id) || relative_bounds(old, &self.elements) != bounds
                {
                    edits.push(Edit::SetBounds(*id, bounds));
                }
            }
        }

        self.elements = std::mem::take(&mut next.elements);
        self.focus = Some(next.focus);
        self.source = Some(frame);
        edits
    }

    /// Whether [`Self::settle`] has something to do.
    pub(crate) fn is_unsettled(&self) -> bool {
        !self.unsettled.is_empty()
    }

    /// Fills the live regions the last updates mounted, which makes them
    /// announce themselves.
    pub(crate) fn settle(&mut self) -> Vec<Edit> {
        self.unsettled
            .drain(..)
            .filter_map(|id| Some(Edit::SetText(id, self.elements.get(&id)?.text.clone())))
            .collect()
    }

    /// What should hold DOM focus as of the last update.
    pub(crate) fn focus(&self) -> Option<&FocusTarget> {
        self.focus.as_ref()
    }

    /// Whether GPUI considers `id` focused.
    pub(crate) fn is_focused(&self, id: NodeId) -> bool {
        self.source.as_ref().is_some_and(|frame| frame.focus == id)
    }

    /// Whether activating `id` begins text entry.
    pub(crate) fn begins_text_entry(&self, id: NodeId) -> bool {
        self.node(id)
            .is_some_and(|node| is_text_field(node.role()) && !node.is_disabled())
    }

    pub(crate) fn supports(&self, id: NodeId, action: Action) -> bool {
        self.node(id)
            .is_some_and(|node| node.supports_action(action))
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        let nodes = &self.source.as_ref()?.nodes;
        nodes
            .iter()
            .find(|(node_id, _)| *node_id == id)
            .map(|(_, node)| node)
    }

    /// Mounts what is missing from an element's children, moving as few of
    /// the elements already there as possible: a moved element loses DOM focus
    /// and the screen reader's place in it.
    fn place_children(
        &self,
        parent: NodeId,
        next: &HashMap<NodeId, Element>,
        edits: &mut Vec<Edit>,
    ) {
        let children = &next[&parent].children;
        let old: &[NodeId] = self
            .elements
            .get(&parent)
            .map_or(&[], |element| &element.children);
        if children == old {
            return;
        }
        let old_index: HashMap<NodeId, usize> = old
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, index))
            .collect();
        let survivors: Vec<(NodeId, usize)> = children
            .iter()
            .filter_map(|id| Some((*id, *old_index.get(id)?)))
            .collect();
        let settled = longest_increasing(&survivors);
        // From the end, so the element each one goes before is in place.
        let mut before = None;
        for id in children.iter().rev() {
            if !settled.contains(id) {
                edits.push(Edit::Mount {
                    id: *id,
                    parent,
                    before,
                });
            }
            before = Some(*id);
        }
    }
}

/// The largest set of survivors already in the right relative order.
fn longest_increasing(survivors: &[(NodeId, usize)]) -> HashSet<NodeId> {
    // `tails[n]` is the survivor ending the best run of length `n + 1`.
    let mut tails: Vec<usize> = Vec::new();
    let mut previous: Vec<Option<usize>> = Vec::with_capacity(survivors.len());
    for (index, (_, old)) in survivors.iter().enumerate() {
        let length = tails.partition_point(|tail| survivors[*tail].1 < *old);
        previous.push(length.checked_sub(1).map(|length| tails[length]));
        if length == tails.len() {
            tails.push(index);
        } else {
            tails[length] = index;
        }
    }
    let mut run = HashSet::with_capacity(tails.len());
    let mut current = tails.last().copied();
    while let Some(index) = current {
        run.insert(survivors[index].0);
        current = previous[index];
    }
    run
}

fn relative_bounds(element: &Element, elements: &HashMap<NodeId, Element>) -> Rect {
    let origin = element
        .parent
        .and_then(|parent| elements.get(&parent))
        .map_or((0., 0.), |parent| (parent.bounds.x, parent.bounds.y));
    Rect {
        x: element.bounds.x - origin.0,
        y: element.bounds.y - origin.1,
        ..element.bounds
    }
}

fn attribute<'a>(attributes: &'a [(&'static str, String)], name: &str) -> Option<&'a String> {
    attributes
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, value)| value)
}

/// The element a node is inside, for the text that element speaks.
#[derive(Clone, Copy)]
struct Spoken {
    by: NodeId,
    /// Whether it speaks all the text inside it, as an atomic element does.
    all: bool,
}

struct Built {
    elements: HashMap<NodeId, Element>,
    /// Parents before their children.
    order: Vec<NodeId>,
    focus: FocusTarget,
}

struct Builder<'a> {
    nodes: HashMap<NodeId, &'a Node>,
    scale_factor: f64,
    elements: HashMap<NodeId, Element>,
    order: Vec<NodeId>,
    /// Which element stands for each node: its own, or the one its text went
    /// into.
    element_of: HashMap<NodeId, NodeId>,
    /// The field the text control stands in for.
    edited: Option<NodeId>,
}

impl<'a> Builder<'a> {
    fn build(frame: &'a Frame) -> Option<Built> {
        let nodes: HashMap<NodeId, &Node> =
            frame.nodes.iter().map(|(id, node)| (*id, node)).collect();
        let root = *nodes.get(&frame.root)?;
        let mut builder = Builder {
            nodes,
            scale_factor: frame.scale_factor,
            elements: HashMap::with_capacity(frame.nodes.len()),
            order: Vec::with_capacity(frame.nodes.len()),
            element_of: HashMap::with_capacity(frame.nodes.len()),
            edited: None,
        };
        builder.edited = builder.edited_field(frame);

        let mut attributes = vec![("role", "group".to_string())];
        if let Some(title) = root.label().filter(|title| !title.is_empty()) {
            attributes.push(("aria-label", title.to_string()));
        }
        builder.order.push(frame.root);
        builder.element_of.insert(frame.root, frame.root);
        builder.elements.insert(
            frame.root,
            Element {
                attributes,
                bounds: Rect {
                    x: 0.,
                    y: 0.,
                    width: frame.size.0,
                    height: frame.size.1,
                },
                ..Element::default()
            },
        );
        for child in root.children() {
            builder.add(*child, frame.root, None);
        }

        let focus = builder.focus_target(frame);
        if let FocusTarget::Node(id) = &focus
            && *id != frame.root
            && let Some(element) = builder.elements.get_mut(id)
            && attribute(&element.attributes, "tabindex").is_none()
        {
            element.attributes.push(("tabindex", "-1".to_string()));
        }
        Some(Built {
            elements: builder.elements,
            order: builder.order,
            focus,
        })
    }

    fn bounds(&self, node: &Node) -> Option<Rect> {
        // Whole CSS pixels are all assistive technology needs, and keep
        // subpixel motion from producing edits.
        let bounds = node.bounds()?;
        let x = (bounds.x0 / self.scale_factor).round();
        let y = (bounds.y0 / self.scale_factor).round();
        Some(Rect {
            x,
            y,
            width: ((bounds.x1 / self.scale_factor).round() - x).max(1.),
            height: ((bounds.y1 / self.scale_factor).round() - y).max(1.),
        })
    }

    /// The field being edited. Often the focused node; otherwise GPUI focuses
    /// an editor nested in the node that describes the field, and the field is
    /// the smallest one around the editor.
    fn edited_field(&self, frame: &Frame) -> Option<NodeId> {
        let input = frame.text_input?;
        if let Some(node) = self.nodes.get(&frame.focus)
            && is_text_field(node.role())
        {
            return Some(frame.focus);
        }
        frame
            .nodes
            .iter()
            .filter(|(_, node)| is_text_field(node.role()))
            .filter_map(|(id, node)| Some((*id, self.bounds(node)?)))
            .filter(|(_, bounds)| bounds.contains(&input))
            .min_by(|(_, a), (_, b)| (a.width * a.height).total_cmp(&(b.width * b.height)))
            .map(|(id, _)| id)
    }

    fn focus_target(&self, frame: &Frame) -> FocusTarget {
        let focused = self
            .element_of
            .get(&frame.focus)
            .copied()
            .unwrap_or(frame.root);
        let Some(input) = frame.text_input else {
            return FocusTarget::Node(focused);
        };
        let mut control = TextControl {
            attributes: Vec::new(),
            bounds: input,
        };
        let described = self.edited.unwrap_or(frame.focus);
        if described != frame.root
            && let Some(node) = self.nodes.get(&described)
        {
            if let Some(field) = self.edited.and_then(|id| self.elements.get(&id)) {
                control.bounds = field.bounds;
            }
            if let Some(label) = self.name(node) {
                control.attributes.push(("aria-label", label));
            }
            if let Some(description) = node.description() {
                control
                    .attributes
                    .push(("aria-description", description.to_string()));
            }
            if let Some(placeholder) = node.placeholder() {
                control
                    .attributes
                    .push(("aria-placeholder", placeholder.to_string()));
            }
            if let Some(invalid) = node.invalid() {
                control
                    .attributes
                    .push(("aria-invalid", invalid_token(invalid).to_string()));
            }
        }
        // A list driven from a text field: the field keeps the keyboard, and
        // names the item the keys are on.
        if focused != frame.root
            && Some(focused) != self.edited
            && let Some(element) = self.elements.get(&focused)
            && let Some(id) = attribute(&element.attributes, "id")
        {
            control
                .attributes
                .push(("aria-activedescendant", id.clone()));
        }
        FocusTarget::TextControl(control)
    }

    /// Adds a node and what is under it to `parent`. `inside` is the closest
    /// element whose own name or text may already say what plain text found
    /// here says.
    fn add(&mut self, id: NodeId, parent: NodeId, inside: Option<Spoken>) {
        let Some(node) = self.nodes.get(&id).copied() else {
            return;
        };
        if node.is_hidden() || self.element_of.contains_key(&id) {
            return;
        }
        let (kind, role) = role_kind(node.role());
        if kind == RoleKind::Text
            && let Some(owner) = inside.filter(|spoken| self.says(spoken, node))
        {
            self.element_of.insert(id, owner.by);
            return;
        }
        if kind == RoleKind::Transparent {
            self.element_of
                .insert(id, inside.map_or(parent, |spoken| spoken.by));
            // An editor's text runs: its value already says what they do.
            if node.role() != Role::TextRun {
                for child in node.children() {
                    self.add(*child, parent, inside);
                }
            }
            return;
        }

        let edited = self.edited == Some(id);
        let mut element = Element {
            parent: Some(parent),
            bounds: self
                .bounds(node)
                .unwrap_or_else(|| self.elements[&parent].bounds),
            live: node.live().unwrap_or(role_live(node.role())) != Live::Off,
            ..Element::default()
        };
        if edited {
            element.attributes = vec![
                ("role", "group".to_string()),
                ("aria-owns", TEXT_CONTROL_ID.to_string()),
            ];
        } else {
            self.describe(node, kind, role, &mut element);
        }
        if let Some(author_id) = node.author_id() {
            element.attributes.push(("id", author_id.to_string()));
        } else if node.supports_action(Action::Focus) || node.is_selected().is_some() {
            // So a text field can name it in `aria-activedescendant`.
            element
                .attributes
                .push(("id", format!("gpui-node-{:x}", id.0)));
        }
        element.clickable = !edited
            && !node.is_disabled()
            && (kind == RoleKind::TextField || node.supports_action(Action::Click));

        element.touchable = !edited
            && (matches!(kind, RoleKind::Atomic | RoleKind::TextField)
                || element.clickable
                || !element.text.is_empty());

        self.elements
            .get_mut(&parent)
            .expect("parents are added first")
            .children
            .push(id);
        self.order.push(id);
        self.element_of.insert(id, id);
        self.elements.insert(id, element);

        // An atomic element's children go beside it. The edited field holds
        // the text control and nothing else.
        let inner_parent = match kind {
            RoleKind::Atomic | RoleKind::TextField | RoleKind::Text => parent,
            _ => id,
        };
        let spoken = Spoken {
            by: id,
            all: matches!(kind, RoleKind::Atomic | RoleKind::TextField),
        };
        for child in node.children() {
            self.add(*child, inner_parent, Some(spoken));
        }

        // A container with nothing to move into is read as its label.
        if kind == RoleKind::Container {
            let element = self.elements.get_mut(&id).expect("inserted above");
            if element.children.is_empty()
                && element.text.is_empty()
                && let Some(index) = element
                    .attributes
                    .iter()
                    .position(|(name, _)| *name == "aria-label")
            {
                element.text = element.attributes.remove(index).1;
                element.font_size = font_size(&element.text, &element.bounds);
            }
        }
    }

    /// Whether an element's own name or text already contains a text node.
    fn says(&self, spoken: &Spoken, node: &Node) -> bool {
        spoken.all
            || own_text(node).is_none_or(|text| {
                self.elements
                    .get(&spoken.by)
                    .is_some_and(|element| element.text.contains(&text))
            })
    }

    /// A node's name: its label, or the text inside it.
    fn name(&self, node: &Node) -> Option<String> {
        if let Some(label) = node.label().filter(|label| !label.is_empty()) {
            return Some(label.to_string());
        }
        let mut texts = Vec::new();
        self.collect_text(node, &mut texts);
        (!texts.is_empty()).then(|| texts.join(" "))
    }

    fn collect_text(&self, node: &Node, texts: &mut Vec<String>) {
        for child in node.children() {
            let Some(child) = self.nodes.get(child) else {
                continue;
            };
            if child.is_hidden() {
                continue;
            }
            match role_kind(child.role()).0 {
                RoleKind::Text => texts.extend(own_text(child)),
                RoleKind::Transparent if child.role() != Role::TextRun => {
                    self.collect_text(child, texts)
                }
                _ => {}
            }
        }
    }

    fn describe(
        &self,
        node: &Node,
        kind: RoleKind,
        role: Option<&'static str>,
        element: &mut Element,
    ) {
        let mut set = |name: &'static str, value: String| element.attributes.push((name, value));
        if let Some(role) = role {
            set("role", role.to_string());
        }
        match kind {
            RoleKind::Text | RoleKind::Item | RoleKind::Live => {
                element.text = own_text(node).unwrap_or_default();
            }
            RoleKind::Atomic => {
                if let Some(name) = self.name(node) {
                    set("aria-label", name);
                }
            }
            RoleKind::TextField => {
                if let Some(name) = self.name(node) {
                    set("aria-label", name);
                }
                if node.role() != Role::PasswordInput {
                    element.text = node.value().unwrap_or_default().to_string();
                }
                if node.role() == Role::MultilineTextInput {
                    set("aria-multiline", "true".to_string());
                }
                if let Some(placeholder) = node.placeholder() {
                    set("aria-placeholder", placeholder.to_string());
                }
                if node.is_read_only() {
                    set("aria-readonly", "true".to_string());
                }
            }
            RoleKind::Container => {
                if let Some(label) = node.label().filter(|label| !label.is_empty()) {
                    set("aria-label", label.to_string());
                }
                element.text = node.value().unwrap_or_default().to_string();
            }
            RoleKind::Transparent => {}
        }

        if let Some(description) = node.description() {
            set("aria-description", description.to_string());
        }
        if let Some(shortcut) = node.keyboard_shortcut() {
            set("aria-keyshortcuts", shortcut.to_string());
        }
        if let Some(description) = node.role_description() {
            set("aria-roledescription", description.to_string());
        }
        if node.is_disabled() {
            set("aria-disabled", "true".to_string());
        }
        if node.is_modal() {
            set("aria-modal", "true".to_string());
        }
        if node.is_required() {
            set("aria-required", "true".to_string());
        }
        if node.is_busy() {
            set("aria-busy", "true".to_string());
        }
        if node.is_multiselectable() {
            set("aria-multiselectable", "true".to_string());
        }
        if let Some(invalid) = node.invalid() {
            set("aria-invalid", invalid_token(invalid).to_string());
        }
        if let Some(popup) = node.has_popup() {
            let popup = match popup {
                HasPopup::Menu => "menu",
                HasPopup::Listbox => "listbox",
                HasPopup::Tree => "tree",
                HasPopup::Grid => "grid",
                HasPopup::Dialog => "dialog",
            };
            set("aria-haspopup", popup.to_string());
        }

        let checkable = matches!(
            role,
            Some(
                "checkbox"
                    | "switch"
                    | "radio"
                    | "menuitemcheckbox"
                    | "menuitemradio"
                    | "option"
                    | "treeitem"
            )
        );
        if let Some(toggled) = node.toggled() {
            let value = match toggled {
                Toggled::True => "true",
                Toggled::False => "false",
                Toggled::Mixed => "mixed",
            };
            let name = if checkable {
                "aria-checked"
            } else {
                "aria-pressed"
            };
            set(name, value.to_string());
        }
        let mut current = node.aria_current().map(|current| match current {
            AriaCurrent::False => "false",
            AriaCurrent::True => "true",
            AriaCurrent::Page => "page",
            AriaCurrent::Step => "step",
            AriaCurrent::Location => "location",
            AriaCurrent::Date => "date",
            AriaCurrent::Time => "time",
        });
        if let Some(selected) = node.is_selected() {
            match role {
                Some(
                    "option" | "tab" | "row" | "gridcell" | "rowheader" | "columnheader"
                    | "treeitem",
                ) => set("aria-selected", selected.to_string()),
                Some("radio") if node.toggled().is_none() => {
                    set("aria-checked", selected.to_string())
                }
                // ARIA does not let other roles be selected.
                _ if selected => current = current.or(Some("true")),
                _ => {}
            }
        }
        if let Some(current) = current {
            set("aria-current", current.to_string());
        }
        if let Some(expanded) = node.is_expanded() {
            set("aria-expanded", expanded.to_string());
        }
        if let Some(orientation) = node.orientation() {
            let orientation = format!("{orientation:?}").to_lowercase();
            set("aria-orientation", orientation);
        }

        let ranged = matches!(
            role,
            Some("slider" | "spinbutton" | "progressbar" | "meter" | "scrollbar" | "separator")
        );
        if ranged {
            for (name, value) in [
                ("aria-valuenow", node.numeric_value()),
                ("aria-valuemin", node.min_numeric_value()),
                ("aria-valuemax", node.max_numeric_value()),
            ] {
                if let Some(value) = value {
                    set(name, value.to_string());
                }
            }
        }
        if kind == RoleKind::Atomic
            && let Some(value) = node.value().filter(|value| !value.is_empty())
        {
            if ranged {
                set("aria-valuetext", value.to_string());
            } else if node.description().is_none() {
                // No other atomic role has a value in ARIA.
                set("aria-description", value.to_string());
            }
        }

        if let Some(level) = node.level() {
            set("aria-level", level.to_string());
        }
        if let Some(position) = node.position_in_set() {
            // AccessKit counts from zero and ARIA from one.
            set("aria-posinset", (position + 1).to_string());
        }
        if let Some(size) = node.size_of_set() {
            set("aria-setsize", size.to_string());
        }
        for (name, index) in [
            ("aria-rowindex", node.row_index()),
            ("aria-colindex", node.column_index()),
        ] {
            if let Some(index) = index {
                set(name, (index + 1).to_string());
            }
        }
        for (name, count) in [
            ("aria-rowcount", node.row_count()),
            ("aria-colcount", node.column_count()),
        ] {
            if let Some(count) = count {
                set(name, count.to_string());
            }
        }

        // Some screen readers announce a region twice when its role already
        // says as much.
        if let Some(live) = node.live()
            && (kind != RoleKind::Live || live != role_live(node.role()))
        {
            let live = match live {
                Live::Off => "off",
                Live::Polite => "polite",
                Live::Assertive => "assertive",
            };
            set("aria-live", live.to_string());
        }
        if node.is_live_atomic() {
            set("aria-atomic", "true".to_string());
        }
        if let Some(language) = node.language() {
            set("lang", language.to_string());
        }
        // A field takes DOM focus only by being activated. Screen readers
        // focus what they move onto, which would open the keyboard.
        if kind != RoleKind::TextField && node.supports_action(Action::Focus) {
            set("tabindex", "-1".to_string());
        }
        element.font_size = font_size(&element.text, &element.bounds);
    }
}

/// How live ARIA makes a role that does not say.
fn role_live(role: Role) -> Live {
    match role {
        Role::Alert => Live::Assertive,
        Role::Status | Role::Log => Live::Polite,
        _ => Live::Off,
    }
}

/// What a node reads as when it is read as text: its label and its value.
fn own_text(node: &Node) -> Option<String> {
    let label = node.label().filter(|label| !label.is_empty());
    let value = node.value().filter(|value| !value.is_empty());
    match (label, value) {
        (Some(label), Some(value)) if label != value => Some(format!("{label}\n{value}")),
        (Some(text), _) | (None, Some(text)) => Some(text.to_string()),
        (None, None) => None,
    }
}

fn invalid_token(invalid: Invalid) -> &'static str {
    match invalid {
        Invalid::True => "true",
        Invalid::Grammar => "grammar",
        Invalid::Spelling => "spelling",
    }
}

/// A font size at which `text` roughly fills `bounds`.
///
/// Assistive technology outlines and hit-tests text by its laid-out lines, not
/// by the element around it. Estimating from the character count puts those
/// lines about where the canvas painted the text, without measuring anything.
fn font_size(text: &str, bounds: &Rect) -> f64 {
    if text.is_empty() {
        return 0.;
    }
    // In ems: CJK characters are about square, others about half as wide.
    let width: f64 = text
        .chars()
        .map(|character| if character >= '\u{2e80}' { 1. } else { 0.5 })
        .sum();
    // Rounded down, so that small resizes do not change it.
    (bounds.width * bounds.height / width)
        .sqrt()
        .min(bounds.height)
        .clamp(1., 64.)
        .floor()
}

#[cfg(test)]
#[path = "a11y_tree_tests.rs"]
mod tests;
