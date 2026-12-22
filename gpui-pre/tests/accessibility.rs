//! The accessibility tree, driven through the test platform.

use gpui::accesskit::{Action, ActionData, NodeId, Role};
use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, Invalid, Live, ParentElement, Render,
    StatefulInteractiveElement, Styled, TestAppContext, VisualTestContext, Window, div,
};

struct AccessibleView {
    focus: FocusHandle,
    log: Vec<String>,
}

impl Render for AccessibleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        div()
            .size_full()
            .child(
                div()
                    .id("send")
                    .role(Role::Button)
                    .aria_label("Send")
                    .track_focus(&self.focus)
                    .size_10()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.log.push("click".to_string());
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("size")
                    .role(Role::Slider)
                    .aria_label("Size")
                    .size_10()
                    .on_a11y_action(Action::SetValue, move |data, _, cx| {
                        this.update(cx, |this, _| this.log.push(format!("{data:?}")));
                    }),
            )
            .child(
                div()
                    .id("log")
                    .role(Role::Label)
                    .aria_label(format!("{} done", self.log.len())),
            )
    }
}

fn accessibility_tree(cx: &mut VisualTestContext) -> Option<serde_json::Value> {
    cx.update(|window, _| window.debug_a11y_tree_json())
        .map(|json| serde_json::from_str(&json).expect("the dump is JSON"))
}

fn node_labelled(tree: &serde_json::Value, label: &str) -> (String, NodeId) {
    tree["nodes"]
        .as_object()
        .expect("nodes")
        .iter()
        .find(|(_, node)| node["aria"]["label"] == label)
        .map(|(key, node)| {
            let id = node["accesskit_id"].as_str().expect("id");
            (key.clone(), NodeId(id.parse().expect("a number")))
        })
        .unwrap_or_else(|| panic!("no node is labelled {label}: {tree:#}"))
}

#[gpui::test]
fn test_accessibility_is_built_once_activated(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| AccessibleView {
        focus: cx.focus_handle(),
        log: Vec::new(),
    });
    assert!(accessibility_tree(cx).is_none());

    cx.activate_accessibility();
    let tree = accessibility_tree(cx).expect("a tree once active");
    let (_, send) = node_labelled(&tree, "Send");
    node_labelled(&tree, "0 done");

    cx.simulate_accessibility_action(send, Action::Click, None);
    let tree = accessibility_tree(cx).expect("a tree");
    node_labelled(&tree, "1 done");

    cx.simulate_accessibility_action(send, Action::Focus, None);
    let tree = accessibility_tree(cx).expect("a tree");
    let (key, _) = node_labelled(&tree, "Send");
    assert_eq!(tree["gpui_focus"], key);

    let (_, size) = node_labelled(&tree, "Size");
    cx.simulate_accessibility_action(size, Action::SetValue, Some(ActionData::NumericValue(3.)));
    view.read_with(cx, |view, _| {
        assert_eq!(view.log, ["click", "Some(NumericValue(3.0))"]);
    });
}

struct FormView;

impl Render for FormView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let field = |id: &'static str| div().id(id).role(Role::TextInput).aria_label(id);
        let button = |id: &'static str| div().id(id).role(Role::Button).aria_label(id);
        div()
            .child(field("address").aria_invalid(Invalid::True))
            .child(field("name"))
            .child(button("save").aria_disabled(true))
            .child(button("cancel").aria_disabled(false))
    }
}

#[gpui::test]
fn test_disabled_and_invalid_are_reported(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| FormView);
    cx.activate_accessibility();
    let tree = accessibility_tree(cx).expect("a tree");
    let aria = |label| {
        let (key, _) = node_labelled(&tree, label);
        tree["nodes"][key]["aria"].clone()
    };
    assert_eq!(aria("address")["invalid"], "True");
    assert!(aria("name")["invalid"].is_null());
    assert_eq!(aria("save")["disabled"], true);
    assert!(aria("cancel")["disabled"].is_null());
}

struct LiveView;

impl Render for LiveView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let label = |id: &'static str| div().id(id).role(Role::Label).aria_label(id);
        div()
            .child(
                div()
                    .id("alert")
                    .role(Role::Alert)
                    .aria_label("alert")
                    .aria_live(Live::Assertive)
                    .child(label("detail"))
                    .child(label("progress").aria_live(Live::Polite))
                    .child(
                        div().child(
                            div()
                                .id("dismiss")
                                .role(Role::Button)
                                .aria_label("dismiss")
                                .child(label("icon")),
                        ),
                    ),
            )
            .child(
                div()
                    .id("unnamed")
                    .role(Role::Group)
                    .aria_live(Live::Polite)
                    .child(label("message")),
            )
            .child(label("elsewhere"))
    }
}

#[gpui::test]
fn test_a_named_live_region_is_announced_without_what_is_inside(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| LiveView);
    cx.activate_accessibility();
    let tree = accessibility_tree(cx).expect("a tree");
    let live = |label| {
        let (key, _) = node_labelled(&tree, label);
        tree["nodes"][key]["aria"]["live"].as_str()
    };
    assert_eq!(live("alert"), Some("Assertive"));
    assert_eq!(live("detail"), Some("Off"));
    assert_eq!(live("dismiss"), Some("Off"));
    // Set by the element itself.
    assert_eq!(live("progress"), Some("Polite"));
    // Inherited: "icon" from the button, "message" from a region that has
    // nothing to say of its own.
    assert_eq!(live("icon"), None);
    assert_eq!(live("message"), None);
    assert_eq!(live("elsewhere"), None);
}

#[gpui::test]
#[should_panic(expected = "accessibility is disabled")]
fn test_activating_disabled_accessibility_fails(cx: &mut TestAppContext) {
    cx.disable_accessibility();
    let (_, cx) = cx.add_window_view(|_, cx| AccessibleView {
        focus: cx.focus_handle(),
        log: Vec::new(),
    });
    cx.activate_accessibility();
}
