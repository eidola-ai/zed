use super::*;
use gpui::accesskit::Rect as NodeRect;
use std::collections::BTreeMap;

const ROOT: NodeId = NodeId(0);

/// Applies edits the way the DOM does, panicking on any the DOM could not.
#[derive(Default)]
struct Dom {
    elements: HashMap<NodeId, DomElement>,
}

#[derive(Default)]
struct DomElement {
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    attributes: BTreeMap<&'static str, String>,
    text: String,
    bounds: Rect,
    clickable: bool,
    touchable: bool,
}

impl Dom {
    fn new() -> Self {
        let mut dom = Self::default();
        dom.elements.insert(ROOT, DomElement::default());
        dom
    }

    fn detach(&mut self, id: NodeId) {
        if let Some(parent) = self.elements.get_mut(&id).unwrap().parent.take()
            && let Some(parent) = self.elements.get_mut(&parent)
        {
            parent.children.retain(|child| *child != id);
        }
    }

    fn apply(&mut self, edits: &[Edit]) {
        for edit in edits {
            match edit {
                Edit::Create(id) => {
                    assert!(self.elements.insert(*id, DomElement::default()).is_none());
                }
                Edit::Mount { id, parent, before } => {
                    let mut above = Some(*parent);
                    while let Some(ancestor) = above {
                        assert_ne!(ancestor, *id, "mounted inside itself");
                        above = self.elements[&ancestor].parent;
                    }
                    self.detach(*id);
                    self.elements.get_mut(id).unwrap().parent = Some(*parent);
                    let children = &mut self.elements.get_mut(parent).unwrap().children;
                    let index = before.map_or(children.len(), |before| {
                        children.iter().position(|child| *child == before).unwrap()
                    });
                    children.insert(index, *id);
                }
                Edit::Remove(id) => {
                    self.detach(*id);
                    self.elements.remove(id).unwrap();
                }
                Edit::SetAttribute(id, name, value) => {
                    let attributes = &mut self.elements.get_mut(id).unwrap().attributes;
                    attributes.insert(name, value.clone());
                }
                Edit::RemoveAttribute(id, name) => {
                    let attributes = &mut self.elements.get_mut(id).unwrap().attributes;
                    attributes.remove(name).unwrap();
                }
                Edit::SetText(id, text) => {
                    self.elements.get_mut(id).unwrap().text = text.clone();
                }
                Edit::SetBounds(id, bounds) => {
                    self.elements.get_mut(id).unwrap().bounds = *bounds;
                }
                Edit::SetFontSize(..) => {}
                Edit::SetClickable(id, clickable) => {
                    self.elements.get_mut(id).unwrap().clickable = *clickable;
                }
                Edit::SetTouchable(id, touchable) => {
                    self.elements.get_mut(id).unwrap().touchable = *touchable;
                }
            }
        }
    }

    fn attribute(&self, id: u64, name: &str) -> Option<&str> {
        self.elements[&NodeId(id)]
            .attributes
            .get(name)
            .map(String::as_str)
    }

    fn children(&self, id: NodeId) -> Vec<u64> {
        self.elements[&id].children.iter().map(|id| id.0).collect()
    }

    fn text(&self, id: u64) -> &str {
        &self.elements[&NodeId(id)].text
    }

    /// Everything about the DOM, for comparing two of them.
    fn outline(&self, id: NodeId, depth: usize, out: &mut String) {
        let element = &self.elements[&id];
        out.push_str(&format!(
            "{:depth$}{} {:?} {:?} {:?} {} {}\n",
            "",
            id.0,
            element.attributes,
            element.text,
            element.bounds,
            element.clickable,
            element.touchable
        ));
        for child in &element.children {
            assert_eq!(self.elements[child].parent, Some(id));
            self.outline(*child, depth + 1, out);
        }
    }
}

fn node(role: Role, label: &str, children: &[u64]) -> Node {
    let mut node = Node::new(role);
    if !label.is_empty() {
        node.set_label(label.to_string());
    }
    node.set_children(children.iter().map(|id| NodeId(*id)).collect::<Vec<_>>());
    node.set_bounds(NodeRect {
        x0: 0.,
        y0: 0.,
        x1: 200.,
        y1: 80.,
    });
    node
}

fn at(mut node: Node, x: f64, y: f64, width: f64, height: f64) -> Node {
    // Tests run at two device pixels per CSS pixel.
    node.set_bounds(NodeRect {
        x0: x * 2.,
        y0: y * 2.,
        x1: (x + width) * 2.,
        y1: (y + height) * 2.,
    });
    node
}

fn frame(nodes: Vec<(u64, Node)>) -> Frame {
    Frame {
        nodes: nodes
            .into_iter()
            .map(|(id, node)| (NodeId(id), node))
            .collect(),
        root: ROOT,
        focus: ROOT,
        scale_factor: 2.,
        size: (400., 800.),
        text_input: None,
    }
}

fn mirror(nodes: Vec<(u64, Node)>) -> (A11yTree, Dom) {
    let mut tree = A11yTree::default();
    let mut dom = Dom::new();
    dom.apply(&tree.update(frame(nodes)));
    (tree, dom)
}

#[test]
fn an_unchanged_tree_yields_no_edits() {
    let nodes = || {
        vec![
            (0, node(Role::Window, "Eidola", &[1, 2])),
            (1, node(Role::Button, "Send", &[])),
            (2, node(Role::Label, "Hello", &[])),
        ]
    };
    let (mut tree, dom) = mirror(nodes());
    assert_eq!(dom.children(ROOT), [1, 2]);
    assert_eq!(dom.attribute(0, "aria-label"), Some("Eidola"));
    assert!(tree.update(frame(nodes())).is_empty());
}

#[test]
fn a_change_edits_only_what_changed() {
    let (mut tree, mut dom) = mirror(vec![
        (0, node(Role::Window, "", &[1, 2])),
        (1, node(Role::Switch, "Private", &[])),
        (2, node(Role::Label, "Hello", &[])),
    ]);
    let mut switch = node(Role::Switch, "Private", &[]);
    switch.set_toggled(Toggled::True);
    let edits = tree.update(frame(vec![
        (0, node(Role::Window, "", &[1, 2])),
        (1, switch),
        (2, node(Role::Label, "Hello", &[])),
    ]));
    assert_eq!(
        edits,
        [Edit::SetAttribute(
            NodeId(1),
            "aria-checked",
            "true".to_string()
        )]
    );
    dom.apply(&edits);

    let edits = tree.update(frame(vec![
        (0, node(Role::Window, "", &[1, 2])),
        (1, node(Role::Switch, "Private", &[])),
        (2, node(Role::Label, "Goodbye", &[])),
    ]));
    assert_eq!(
        edits,
        [
            Edit::RemoveAttribute(NodeId(1), "aria-checked"),
            Edit::SetText(NodeId(2), "Goodbye".to_string()),
            Edit::SetFontSize(NodeId(2), 33.),
        ]
    );
}

#[test]
fn moving_a_container_moves_its_contents_with_one_edit() {
    let tree_at = |y| {
        vec![
            (0, node(Role::Window, "", &[1])),
            (1, at(node(Role::List, "Spaces", &[2]), 0., y, 400., 300.)),
            (
                2,
                at(node(Role::ListItem, "One", &[]), 10., y + 20., 380., 44.),
            ),
        ]
    };
    let (mut tree, dom) = mirror(tree_at(100.));
    assert_eq!(
        dom.elements[&NodeId(2)].bounds,
        Rect {
            x: 10.,
            y: 20.,
            width: 380.,
            height: 44.
        }
    );
    let edits = tree.update(frame(tree_at(60.)));
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert!(matches!(edits[0], Edit::SetBounds(NodeId(1), _)));
}

#[test]
fn scrolling_a_virtualized_list_keeps_the_rows_that_stay() {
    let list = |rows: std::ops::Range<u64>| {
        let ids: Vec<u64> = rows.collect();
        let mut nodes = vec![
            (0, node(Role::Window, "", &[1])),
            (1, node(Role::List, "Spaces", &ids)),
        ];
        nodes.extend(ids.iter().map(|id| (*id, node(Role::ListItem, "Row", &[]))));
        nodes
    };
    let (mut tree, mut dom) = mirror(list(10..20));
    let edits = tree.update(frame(list(12..22)));
    let mounted: Vec<_> = edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::Mount { id, .. } => Some(id.0),
            _ => None,
        })
        .collect();
    assert_eq!(mounted, [21, 20]);
    dom.apply(&edits);
    assert_eq!(dom.children(NodeId(1)), (12..22).collect::<Vec<_>>());
}

#[test]
fn reordering_moves_only_the_element_that_moved() {
    let order = |ids: &[u64]| {
        let mut nodes = vec![(0, node(Role::Window, "", ids))];
        nodes.extend(ids.iter().map(|id| (*id, node(Role::Button, "b", &[]))));
        nodes
    };
    let (mut tree, mut dom) = mirror(order(&[1, 2, 3, 4]));
    for next in [[2, 3, 4, 1], [1, 2, 3, 4]] {
        let edits = tree.update(frame(order(&next)));
        assert_eq!(edits.len(), 1, "{edits:?}");
        assert!(matches!(edits[0], Edit::Mount { id: NodeId(1), .. }));
        dom.apply(&edits);
        assert_eq!(dom.children(ROOT), next);
    }
}

#[test]
fn a_survivor_outlives_the_container_it_was_in() {
    let (mut tree, mut dom) = mirror(vec![
        (0, node(Role::Window, "", &[1])),
        (1, node(Role::Group, "Old", &[2])),
        (2, node(Role::Button, "Kept", &[])),
    ]);
    dom.apply(&tree.update(frame(vec![
        (0, node(Role::Window, "", &[3])),
        (3, node(Role::Group, "New", &[2])),
        (2, node(Role::Button, "Kept", &[])),
    ])));
    assert_eq!(dom.children(ROOT), [3]);
    assert_eq!(dom.children(NodeId(3)), [2]);
    assert_eq!(dom.attribute(2, "aria-label"), Some("Kept"));
    assert!(!dom.elements.contains_key(&NodeId(1)));
}

#[test]
fn controls_inside_an_atomic_element_go_beside_it() {
    let (_, dom) = mirror(vec![
        (0, node(Role::Window, "", &[1])),
        (1, node(Role::Button, "", &[2, 3])),
        (2, node(Role::Label, "Open the space", &[])),
        (3, node(Role::Button, "Archive", &[])),
    ]);
    assert_eq!(dom.children(ROOT), [1, 3]);
    assert_eq!(dom.attribute(1, "aria-label"), Some("Open the space"));
    assert!(dom.children(NodeId(1)).is_empty());
}

#[test]
fn an_item_speaks_its_label_and_value_once() {
    let mut post = node(Role::Article, "You, 3:04 PM", &[2, 3, 4]);
    post.set_value("Hello there");
    let (_, dom) = mirror(vec![
        (0, node(Role::Window, "", &[1])),
        (1, post),
        (2, node(Role::Label, "Hello there", &[])),
        (3, node(Role::Label, "edited", &[])),
        (4, node(Role::Button, "Reply", &[])),
    ]);
    assert_eq!(dom.text(1), "You, 3:04 PM\nHello there");
    assert_eq!(dom.children(NodeId(1)), [3, 4]);
}

#[test]
fn an_empty_container_reads_as_its_label() {
    let mut tree = A11yTree::default();
    let mut dom = Dom::new();
    dom.apply(&tree.update(frame(vec![
        (0, node(Role::Window, "", &[1])),
        (1, node(Role::Region, "Nothing yet", &[])),
    ])));
    assert_eq!(dom.text(1), "Nothing yet");
    assert_eq!(dom.attribute(1, "aria-label"), None);

    dom.apply(&tree.update(frame(vec![
        (0, node(Role::Window, "", &[1])),
        (1, node(Role::Region, "Results", &[2])),
        (2, node(Role::Button, "First", &[])),
    ])));
    assert_eq!(dom.text(1), "");
    assert_eq!(dom.attribute(1, "aria-label"), Some("Results"));
}

#[test]
fn only_elements_with_something_to_say_are_found_by_touch() {
    let (_, dom) = mirror(vec![
        (0, node(Role::Window, "", &[1, 4])),
        (1, node(Role::List, "Spaces", &[2])),
        (2, node(Role::ListItem, "", &[3])),
        (3, node(Role::Label, "First", &[])),
        (4, node(Role::Button, "", &[])),
    ]);
    let touchable = |id| dom.elements[&NodeId(id)].touchable;
    assert_eq!([1, 2, 3, 4].map(touchable), [false, false, true, true]);
}

#[test]
fn hidden_nodes_and_their_contents_are_left_out() {
    let mut hidden = node(Role::Group, "Hidden", &[2]);
    hidden.set_hidden();
    let (_, dom) = mirror(vec![
        (0, node(Role::Window, "", &[1, 3])),
        (1, hidden),
        (2, node(Role::Button, "Unreachable", &[])),
        (3, node(Role::Button, "Shown", &[])),
    ]);
    assert_eq!(dom.children(ROOT), [3]);
}

#[test]
fn states_use_the_attribute_the_role_allows() {
    let selected = |role| {
        let mut node = node(role, "x", &[]);
        node.set_selected(true);
        node
    };
    let mut pressed = node(Role::Button, "x", &[]);
    pressed.set_toggled(Toggled::False);
    pressed.set_expanded(true);
    pressed.set_disabled();
    pressed.add_action(Action::Click);
    let mut slider = node(Role::Slider, "Size", &[]);
    slider.set_numeric_value(3.5);
    slider.set_min_numeric_value(1.);
    slider.set_max_numeric_value(5.);
    slider.set_value("Large");
    let mut option = selected(Role::ListBoxOption);
    option.set_position_in_set(2);
    option.set_size_of_set(9);
    let (_, dom) = mirror(vec![
        (0, node(Role::Window, "", &[1, 2, 3, 4, 5])),
        (1, option),
        (2, selected(Role::ListItem)),
        (3, selected(Role::RadioButton)),
        (4, pressed),
        (5, slider),
    ]);
    assert_eq!(dom.attribute(1, "aria-selected"), Some("true"));
    assert_eq!(dom.attribute(1, "aria-posinset"), Some("3"));
    assert_eq!(dom.attribute(1, "aria-setsize"), Some("9"));
    assert_eq!(dom.attribute(2, "aria-selected"), None);
    assert_eq!(dom.attribute(2, "aria-current"), Some("true"));
    assert_eq!(dom.attribute(3, "aria-checked"), Some("true"));
    assert_eq!(dom.attribute(4, "aria-pressed"), Some("false"));
    assert_eq!(dom.attribute(4, "aria-expanded"), Some("true"));
    assert_eq!(dom.attribute(4, "aria-disabled"), Some("true"));
    assert!(!dom.elements[&NodeId(4)].clickable);
    assert_eq!(dom.attribute(5, "aria-valuenow"), Some("3.5"));
    assert_eq!(dom.attribute(5, "aria-valuemin"), Some("1"));
    assert_eq!(dom.attribute(5, "aria-valuemax"), Some("5"));
    assert_eq!(dom.attribute(5, "aria-valuetext"), Some("Large"));
}

#[test]
fn a_live_region_that_appears_is_filled_after_it_is_mounted() {
    let mut tree = A11yTree::default();
    let mut dom = Dom::new();
    // Present from the start: there is nothing to announce.
    dom.apply(&tree.update(frame(vec![
        (0, node(Role::Window, "", &[1])),
        (1, node(Role::Status, "Ready", &[])),
    ])));
    assert_eq!(dom.text(1), "Ready");
    assert!(!tree.is_unsettled());

    let with_alert = |message| {
        frame(vec![
            (0, node(Role::Window, "", &[1, 2])),
            (1, node(Role::Status, "Ready", &[])),
            (2, node(Role::Alert, message, &[])),
        ])
    };
    dom.apply(&tree.update(with_alert("Failed")));
    assert_eq!(dom.text(2), "");
    assert!(tree.is_unsettled());
    // A change before it settles is not lost.
    dom.apply(&tree.update(with_alert("Failed twice")));
    assert_eq!(dom.text(2), "");
    dom.apply(&tree.settle());
    assert_eq!(dom.text(2), "Failed twice");
    assert!(!tree.is_unsettled());
}

#[test]
fn a_field_and_the_control_editing_it_say_that_it_is_invalid() {
    let field = |invalid| {
        let mut field = node(Role::TextInput, "Address", &[]);
        if invalid {
            field.set_invalid(Invalid::True);
        }
        vec![(0, node(Role::Window, "", &[1])), (1, field)]
    };
    let mut tree = A11yTree::default();
    let mut dom = Dom::new();
    dom.apply(&tree.update(frame(field(true))));
    assert_eq!(dom.attribute(1, "aria-invalid"), Some("true"));
    dom.apply(&tree.update(frame(field(false))));
    assert_eq!(dom.attribute(1, "aria-invalid"), None);

    let mut editing = frame(field(true));
    editing.focus = NodeId(1);
    editing.text_input = Some(Rect::default());
    tree.update(editing);
    let Some(FocusTarget::TextControl(control)) = tree.focus() else {
        panic!("the text control should have focus");
    };
    assert_eq!(
        attribute(&control.attributes, "aria-invalid"),
        Some(&"true".to_string())
    );
}

#[test]
fn liveness_is_stated_only_where_it_differs_from_the_role() {
    let live = |role, live| {
        let mut node = node(role, "Said", &[]);
        if let Some(live) = live {
            node.set_live(live);
        }
        let mut tree = A11yTree::default();
        let mut dom = Dom::new();
        dom.apply(&tree.update(frame(vec![(0, self::node(Role::Window, "", &[]))])));
        dom.apply(&tree.update(frame(vec![
            (0, self::node(Role::Window, "", &[1])),
            (1, node),
        ])));
        // A region that will announce itself is filled once it is mounted.
        let announced = dom.text(1).is_empty();
        (dom.attribute(1, "aria-live").map(str::to_string), announced)
    };
    let stated = |value: &str| Some(value.to_string());
    assert_eq!(live(Role::Alert, None), (None, true));
    assert_eq!(live(Role::Alert, Some(Live::Assertive)), (None, true));
    assert_eq!(
        live(Role::Alert, Some(Live::Polite)),
        (stated("polite"), true)
    );
    assert_eq!(live(Role::Alert, Some(Live::Off)), (stated("off"), false));
    assert_eq!(live(Role::Status, Some(Live::Polite)), (None, true));
    assert_eq!(
        live(Role::Label, Some(Live::Polite)),
        (stated("polite"), true)
    );
    assert_eq!(live(Role::Label, Some(Live::Off)), (stated("off"), false));
    assert_eq!(live(Role::Label, None), (None, false));
}

#[test]
fn the_text_control_stands_in_for_the_field_around_it() {
    let nodes = || {
        let mut field = at(
            node(Role::TextInput, "Message", &[2]),
            10.,
            600.,
            380.,
            100.,
        );
        field.set_value("Draft");
        vec![
            (0, node(Role::Window, "", &[1])),
            (1, field),
            (2, at(node(Role::Button, "Post", &[]), 300., 650., 80., 40.)),
        ]
    };
    let (mut tree, mut dom) = mirror(nodes());
    assert_eq!(dom.attribute(1, "role"), Some("textbox"));
    assert_eq!(dom.text(1), "Draft");
    assert!(dom.elements[&NodeId(1)].clickable);
    assert_eq!(
        dom.attribute(1, "tabindex"),
        None,
        "a screen reader moving over a field must not begin editing it"
    );
    assert_eq!(dom.children(ROOT), [1, 2]);

    // GPUI reports no focused node: the focused editor has none of its own.
    let mut editing = frame(nodes());
    editing.text_input = Some(Rect {
        x: 20.,
        y: 610.,
        width: 300.,
        height: 40.,
    });
    dom.apply(&tree.update(editing));
    assert_eq!(dom.attribute(1, "role"), Some("group"));
    assert_eq!(dom.attribute(1, "aria-owns"), Some(TEXT_CONTROL_ID));
    assert_eq!(dom.attribute(1, "aria-label"), None);
    assert_eq!(dom.text(1), "");
    assert!(!dom.elements[&NodeId(1)].clickable);
    assert_eq!(dom.children(ROOT), [1, 2], "its button stays reachable");
    let Some(FocusTarget::TextControl(control)) = tree.focus() else {
        panic!("{:?}", tree.focus());
    };
    assert_eq!(control.attributes, [("aria-label", "Message".to_string())]);
    assert_eq!(control.bounds.y, 600.);

    dom.apply(&tree.update(frame(nodes())));
    assert_eq!(dom.attribute(1, "role"), Some("textbox"));
    assert_eq!(dom.attribute(1, "aria-owns"), None);
    assert_eq!(tree.focus(), Some(&FocusTarget::Node(ROOT)));
}

#[test]
fn a_text_field_names_the_active_item_of_its_list() {
    let mut option = node(Role::ListBoxOption, "Found", &[]);
    option.set_author_id("find/row/0");
    let mut searching = frame(vec![
        (0, node(Role::Window, "", &[1, 2])),
        (
            1,
            at(node(Role::SearchInput, "Find", &[]), 0., 0., 200., 40.),
        ),
        (2, node(Role::ListBox, "Matches", &[3])),
        (3, option),
    ]);
    searching.focus = NodeId(3);
    searching.text_input = Some(Rect {
        x: 0.,
        y: 0.,
        width: 200.,
        height: 40.,
    });
    let mut tree = A11yTree::default();
    tree.update(searching);
    let Some(FocusTarget::TextControl(control)) = tree.focus() else {
        panic!("{:?}", tree.focus());
    };
    assert_eq!(
        control.attributes,
        [
            ("aria-label", "Find".to_string()),
            ("aria-activedescendant", "find/row/0".to_string()),
        ]
    );
}

#[test]
fn focus_falls_on_the_element_that_speaks_for_the_node() {
    let mut focused = frame(vec![
        (0, node(Role::Window, "", &[1])),
        (1, node(Role::Button, "", &[2])),
        (2, node(Role::Label, "Go", &[])),
    ]);
    focused.focus = NodeId(2);
    let mut tree = A11yTree::default();
    let mut dom = Dom::new();
    dom.apply(&tree.update(focused));
    assert_eq!(tree.focus(), Some(&FocusTarget::Node(NodeId(1))));
    assert_eq!(dom.attribute(1, "tabindex"), Some("-1"));
}

/// Whatever sequence of trees arrives, the mirror ends up as if it had been
/// built from the last one alone.
#[test]
fn incremental_edits_agree_with_building_from_scratch() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    const ROLES: [Role; 9] = [
        Role::Button,
        Role::Label,
        Role::Group,
        Role::List,
        Role::ListItem,
        Role::Article,
        Role::Unknown,
        Role::Alert,
        Role::TextInput,
    ];
    let mut tree = A11yTree::default();
    let mut dom = Dom::new();
    for _ in 0..400 {
        let mut ids: Vec<u64> = (1..24).filter(|_| random(3) > 0).collect();
        for index in (1..ids.len()).rev() {
            ids.swap(index, random(index as u64 + 1) as usize);
        }
        let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
        for (index, id) in ids.iter().enumerate() {
            let parent = match random(index as u64 + 1) as usize {
                0 => 0,
                parent => ids[parent - 1],
            };
            children.entry(parent).or_default().push(*id);
        }
        let mut nodes = vec![(
            0,
            node(Role::Window, "w", &children.remove(&0).unwrap_or_default()),
        )];
        for id in &ids {
            let role = ROLES[random(ROLES.len() as u64) as usize];
            let label = ["", "one", "two"][random(3) as usize];
            let under = children.remove(id).unwrap_or_default();
            let bounds = (random(300) as f64, random(300) as f64);
            nodes.push((
                *id,
                at(node(role, label, &under), bounds.0, bounds.1, 50., 20.),
            ));
        }
        dom.apply(&tree.update(frame(nodes.clone())));
        dom.apply(&tree.settle());

        let (_, scratch) = mirror(nodes);
        let (mut incremental, mut whole) = (String::new(), String::new());
        dom.outline(ROOT, 0, &mut incremental);
        scratch.outline(ROOT, 0, &mut whole);
        assert_eq!(incremental, whole);
        assert_eq!(dom.elements.len(), scratch.elements.len());
    }
}
