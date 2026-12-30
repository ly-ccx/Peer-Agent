use super::*;
use crate::{
    rpc::{ControlledPreviewState, ProjectionSnapshot},
    state::{RuntimeBridge, RuntimeSnapshot},
    ui::{shell::build_workbench_callbacks, work_panel::PanelWidth},
};
use nsh_core::{geometry::Size, platform::Os};
use nsh_testing::Headless;
use serde_json::json;

fn projection(done: bool) -> ProjectionSnapshot {
    let mut p = ProjectionSnapshot::default();
    p.items=serde_json::from_value(json!([
        {"matterId":"m95","number":95,"display":{"zh":"#95 核对消息 · 执行中","en":"#95 Review · Running"},
           "presentation":{"phase":if done {"done"}else{"running"},"badgeLabel":{"zh":"执行中","en":"Running"}}},
        {"matterId":"m94","number":94,"display":{"zh":"#94 执行预设","en":"#94 Presets"},
           "presentation":{"phase":"queued","badgeLabel":{"zh":"未启动","en":"Pending"}}},
        {"matterId":"private-reference","number":92,"presentation":{"phase":"needs_user","badgeLabel":{"zh":"待处理","en":"Needs you"}}},
        {"matterId":"closed","number":90,"display":{"zh":"已闭环","en":"Closed"},"presentation":{"phase":"done"}}
    ])).unwrap();
    p
}
#[component]
fn ProjectToolsHarness() -> impl IntoElement {
    let theme = signal(FrostTheme::Paper);
    let tab = signal(WorkbenchTabId::Plan);
    let wide = signal(true);
    provide_context(PanelWidth(wide));
    let lang = signal(Locale::ZhCn);
    let state = signal(RuntimeSnapshot::default());
    let opened = signal(false);
    let ws = WorkbenchWorkspaceState {
        preview_path: Some("local/demo.html".into()),
        controlled_preview: Some(ControlledPreviewState {
            title: "demo.html".into(),
            html_content: "<b>text</b>".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut cbs =
        build_workbench_callbacks(RuntimeBridge::new_isolated(), "local".into(), Some(state));
    cbs.on_open_target = Some(Rc::new(move |selection| {
        assert!(
            matches!(selection,OpenTargetSelection::OpenInEditor{path,..} if path=="local/demo.html")
        );
        opened.set(true);
    }));
    let airspace = OverlayAirspaceCoordinator::new();
    let click = |name: &'static str, f: Rc<dyn Fn()>| {
        view()
            .label(name)
            .test_id(name)
            .on_press(move || f())
            .child(text(name))
    };
    view()
        .flex_1()
        .w_full()
        .flex_col()
        .child(
            view()
                .flex_row()
                .gap(px(5.))
                .child(click(
                    "load",
                    Rc::new(move || {
                        state.update(|s| {
                            s.projections.insert("local".into(), projection(false));
                        })
                    }),
                ))
                .child(click(
                    "done",
                    Rc::new(move || {
                        state.update(|s| {
                            s.projections.insert("local".into(), projection(true));
                        })
                    }),
                ))
                .child(click("en", Rc::new(move || lang.set(Locale::En))))
                .child(click("side", Rc::new(move || wide.set(false))))
                .child(click(
                    "empty",
                    Rc::new(move || {
                        state.update(|s| {
                            s.projections
                                .insert("local".into(), ProjectionSnapshot::default());
                        })
                    }),
                ))
                .child(dynamic(move || opened.get().then(|| text("opened")))),
        )
        .child(dynamic(move || {
            workbench_surface_view(
                theme,
                lang.get(),
                &ws,
                tab,
                signal(DocumentViewMode::Preview),
                signal(DiffDisplayMode::Unified),
                None,
                false,
                airspace,
                Some(false),
                cbs.clone(),
            )
        }))
}
fn project_tools() -> Headless {
    let root = nsh_testing::windowed_root::<ProjectToolsHarness>()
        .capabilities_json(crate::ui::canvas::CANVAS_CAPABILITIES_JSON);
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = Os::MacOs;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(px(980.), px(710.));
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app
}

#[test]
fn workbench_live_matter_plan_uses_localized_projection_without_a_directory_refresh() {
    let mut app = project_tools();
    assert!(!app.shows("0/0"));
    app.press("id:load").unwrap();
    for label in [
        "#95 核对消息",
        "执行中",
        "#94 执行预设",
        "未启动",
        "#92",
        "待处理",
        "3 项未结",
    ] {
        assert!(app.shows(label), "{label}: {:?}", app.screen().texts());
    }
    assert!(!app.shows("已闭环") && !app.shows("private-reference"));
    app.press("id:done").unwrap();
    assert!(!app.shows("#95 核对消息"));
    app.press("id:en").unwrap();
    for label in ["#94 Presets", "Pending", "2 open"] {
        assert!(app.shows(label), "{:?}", app.screen().texts());
    }
    app.press("id:empty").unwrap();
    assert!(app.shows("No open matters"));
}
#[test]
fn workbench_preview_open_shares_tab_row_wide_and_compact() {
    let mut app = project_tools();
    assert!(!app.screen().matches("id:preview-open").unwrap());
    app.press("预览").unwrap();
    assert!(app.shows("demo.html"));
    for w in [980., 352., 280.] {
        if w == 352. {
            app.press("id:side").unwrap();
        }
        app.set_viewport(Size::new(px(w), px(710.))).unwrap();
        let rect = |sel: &str| app.screen().layout(sel).unwrap().unwrap().bounds;
        let toolbar = rect("id:workbench-toolbar");
        let launch = rect("id:preview-open");
        let track = rect("id:workbench-tabs");
        assert!(
            launch.origin.x.0 + launch.size.width.0 <= w - 9.
                && launch.origin.x.0 + launch.size.width.0 >= w - 12.,
            "w={w} {launch:?}"
        );
        assert!(
            launch.origin.x >= track.origin.x + track.size.width,
            "{launch:?} {track:?}"
        );
        assert!(
            toolbar.size.height.0 < 38. && (track.origin.y.0 - launch.origin.y.0).abs() < 5.,
            "w={w} {toolbar:?} {launch:?}"
        );
    }
    app.press("id:open-primary").unwrap();
    assert!(app.shows("opened"));
}

#[component]
fn LocalDocumentPreview() -> impl IntoElement {
    provide_context(PanelWidth(signal(true)));
    let theme = signal(FrostTheme::Paper);
    let tab = signal(WorkbenchTabId::Preview);
    let state = signal(RuntimeSnapshot::default());
    let airspace = OverlayAirspaceCoordinator::new();
    let session = preview_view::LocalHtmlSession(signal(None));
    session
        .expire_when_hidden(move || tab.get() == WorkbenchTabId::Preview && !airspace.is_active());
    provide_context(session);
    let ws = WorkbenchWorkspaceState {
        controlled_preview: Some(ControlledPreviewState {
            title: "demo.html".into(),
            mounted: true,
            html_open: Some(7),
            html_content: "<button onclick='this.disabled=true'>Go</button>".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let click = |id: &'static str, f: Rc<dyn Fn()>| {
        view().test_id(id).on_press(move || f()).child(text(id))
    };
    view()
        .flex_1()
        .flex_col()
        .child(
            view()
                .flex_row()
                .gap(px(10.))
                .child(click("explicit", Rc::new(move || session.0.set(Some(7)))))
                .child(click("old", Rc::new(move || session.0.set(Some(6)))))
                .child(click(
                    "hide",
                    Rc::new(move || airspace.set_open("dialog", true)),
                ))
                .child(click(
                    "reveal",
                    Rc::new(move || airspace.set_open("dialog", false)),
                ))
                .child(click(
                    "refresh",
                    Rc::new(move || {
                        state.update(|s| {
                            s.projections.insert("local".into(), projection(true));
                        })
                    }),
                )),
        )
        .child(workbench_surface_view(
            theme,
            Locale::ZhCn,
            &ws,
            tab,
            signal(DocumentViewMode::Preview),
            signal(DiffDisplayMode::Unified),
            None,
            false,
            airspace,
            Some(true),
            build_workbench_callbacks(RuntimeBridge::new_isolated(), "local".into(), Some(state)),
        ))
}

#[test]
fn local_html_needs_a_current_click_and_expires_on_leave_or_occlusion() {
    let root = nsh_testing::windowed_root::<LocalDocumentPreview>()
        .capabilities_json(crate::ui::canvas::CANVAS_CAPABILITIES_JSON);
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = Os::MacOs;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(px(980.), px(710.));
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    let web = "id:workbench-preview-webview";
    assert!(app.shows("静态预览") && app.screen().matches(web).unwrap());
    app.press("id:old").unwrap();
    assert!(app.shows("静态预览"));
    app.press("id:explicit").unwrap();
    assert!(app.shows("离线交互"));
    let document = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("workbench-preview-webview"))
            .unwrap()
            .id
    };
    let node = document(&app);
    app.press("id:refresh").unwrap();
    assert_eq!(node, document(&app));
    app.press("id:hide").unwrap();
    assert!(!app.screen().matches(web).unwrap());
    app.press("id:reveal").unwrap();
    assert!(app.shows("静态预览") && app.screen().matches(web).unwrap());
    app.press("id:explicit").unwrap();
    assert!(app.shows("离线交互"));
    app.press("文件").unwrap();
    assert!(!app.screen().matches(web).unwrap());
    app.press("预览").unwrap();
    assert!(app.shows("静态预览") && app.screen().matches(web).unwrap());
}

#[component]
fn SourcePreview() -> impl IntoElement {
    let path = "src/timeline.rs";
    let mut source = "fn main() { let 名字 = \"原文\"; }\n".to_string();
    source.push_str(&"// 中文注释 \u{1f600}\n".repeat(1261));
    code_preview_fixture(path, source)
}

fn code_preview_fixture(path: &str, source: String) -> impl IntoElement {
    code_document_fixture(path, source, |_| {
        panic!("opening a view must never issue edits")
    })
}

fn code_document_fixture(
    path: &str,
    source: String,
    on_edit: impl Fn(String) + 'static,
) -> impl IntoElement {
    let theme = signal(FrostTheme::Obsidian);
    let tab = signal(WorkbenchTabId::Documents);
    let mode = signal(DocumentViewMode::Preview);
    let lang = Locale::ZhCn;
    let mut draft =
        crate::rpc::ResourceEditDraftState::open("draft", "here", path, "v1", source.clone());
    draft.draft_text = "fn dirty_draft() {}".into();
    let ws = WorkbenchWorkspaceState {
        active_document: Some(crate::rpc::WorkbenchDocumentState {
            path: path.into(),
            language: crate::rpc::detect_language_from_path(path).into(),
            display_name: path.rsplit('/').next().unwrap().into(),
            content: source,
            ..Default::default()
        }),
        edit_draft: Some(draft),
        ..Default::default()
    };
    let mut cbs = build_workbench_callbacks(RuntimeBridge::new_isolated(), "here".into(), None);
    cbs.on_edit_change = Rc::new(on_edit);
    workbench_surface_view(
        theme,
        lang,
        &ws,
        tab,
        mode,
        signal(DiffDisplayMode::Unified),
        None,
        false,
        OverlayAirspaceCoordinator::new(),
        Some(false),
        cbs,
    )
}

#[test]
fn workbench_code_preview_uses_the_readonly_editor_without_replacing_an_open_draft() {
    let root = nsh_testing::windowed_root::<SourcePreview>();
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = Os::MacOs;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(px(1100.), px(620.));
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    for source in [false, true, false] {
        if source {
            app.press("源码").unwrap()
        } else if app
            .screen()
            .layout("id:wb-source-editor")
            .unwrap()
            .is_some()
        {
            app.press("预览").unwrap()
        }
        app.wait_for(if source {
            "id:wb-source-editor"
        } else {
            "id:wb-readonly-preview"
        })
        .unwrap();
        app.wait(std::time::Duration::from_millis(240)).unwrap();
        let rendered = app.screen().texts().join("");
        assert_eq!(
            rendered.contains("dirty_draft"),
            source,
            "{}",
            rendered.chars().take(280).collect::<String>()
        );
        assert_eq!(
            rendered.contains("名字"),
            !source,
            "{}",
            rendered.chars().take(280).collect::<String>()
        );
        if !source {
            assert!(
                rendered.contains("原文") && rendered.contains("中文注释"),
                "{rendered}"
            );
            assert!(
                app.screen().texts().len() < 600,
                "the editor should virtualize long source files"
            );
        }
    }
}

#[component]
fn EditableSource() -> impl IntoElement {
    let received = signal(String::new());
    view()
        .flex_1()
        .flex_col()
        .child(code_document_fixture(
            "src/lib.rs",
            "fn original() {}".into(),
            move |value| {
                received.set(value);
            },
        ))
        .child(text(move || format!("edit: {}", received.get())))
}

#[test]
fn source_editor_returns_the_complete_draft_after_a_unicode_edit() {
    let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<EditableSource>());
    config.environment.os = Os::MacOs;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(px(1100.), px(620.));
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.press("源码").unwrap();
    app.wait_for("id:wb-source-editor").unwrap();
    app.type_text("id:wb-source-editor", "中文").unwrap();
    assert!(app.shows("edit: 中文fn dirty_draft() {}"));
}

fn compact_poses() -> String {
    format!(
        r#"{{"duration":4.0,"poses":[{}0],"end":"原文"}}"#,
        "0.903259,-0.011,0.01309,0.001745,".repeat(12_400)
    )
}

#[component]
fn JsonPreview() -> impl IntoElement {
    code_preview_fixture("data/poses.json", compact_poses())
}

#[test]
fn compact_json_preview_wraps_to_the_viewport_without_rewriting_the_document() {
    let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<JsonPreview>());
    config.environment.os = Os::MacOs;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(px(1240.), px(760.));
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("id:wb-readonly-preview").unwrap();
    let mut row_chars = usize::MAX;
    for width in [1240., 880.] {
        app.set_viewport(Size::new(px(width), px(760.))).unwrap();
        app.wait(std::time::Duration::from_millis(180)).unwrap();
        let screen = app.screen();
        let visible = screen.texts();
        let preview: Vec<_> = visible.iter().filter(|s| s.contains("0.903259")).collect();
        assert_eq!(visible.iter().filter(|s| **s == "1").count(), 1);
        assert!(
            !visible.contains(&"2"),
            "soft wraps do not invent source lines"
        );
        assert!(
            visible.len() < 600,
            "only visible rows and overscan should mount"
        );
        let widest = preview.iter().map(|s| s.len()).max().unwrap_or(0);
        assert!(widest < row_chars, "rows must reflow as the window narrows");
        row_chars = widest;
        assert!(
            preview.len() >= 3,
            "long JSON should have multiple visual rows"
        );
        let first = visible
            .into_iter()
            .find(|s| s.contains("duration"))
            .unwrap()
            .to_owned();
        app.press(&format!("text:{first}")).unwrap();
        app.press_keys(&["mod+down"]).unwrap();
        app.wait(std::time::Duration::from_millis(180)).unwrap();
        assert!(
            app.screen().texts().join("").contains("原文\"}"),
            "the final byte must be reachable after wrapping"
        );
        app.press_keys(&["mod+up"]).unwrap();
        app.wait(std::time::Duration::from_millis(180)).unwrap();
    }
    app.press_keys(&["mod+a", "mod+c"]).unwrap();
    assert!(
        app.screen().clipboard() == Some(compact_poses().as_str()),
        "copy must preserve original bytes"
    );
}
