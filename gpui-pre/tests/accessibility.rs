//! The accessibility tree, driven through the test platform.

use gpui::accesskit::{Action, ActionData, NodeId, Role};
use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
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
