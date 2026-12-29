use super::*;

#[test]
fn detail_comment_centers_wraps_and_keeps_controls_visible() {
    #[component]
    fn DetailRoot() -> impl IntoElement {
        provide();
        provide_context(RuntimeBridge::new_isolated());
        let theme = signal(FrostTheme::Paper);
        let detail = MatterDetailSnapshot::default();
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let nav = view().w(px(80.)).h(px(18.));
        view()
            .w_full()
            .h_full()
            .flex_col()
            .justify_end()
            .child(
                view()
                    .on_press(draft_rerun(&detail, None, strings))
                    .child(text("预填")),
            )
            .child(composer(theme, &detail, None, Some(("Bot".into(), nav))))
    }
    let field = "id:detail-comment";
    for width in [300., 470., 640.] {
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<DetailRoot>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.viewport = nsh_core::geometry::Size::new(px(width), px(400.));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.first_render().unwrap();
        let bounds = |app: &nsh_testing::Headless, selector: &str| {
            app.screen().layout(selector).unwrap().unwrap().bounds
        };
        let prompt = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn).draft_rerun_prompt;
        // Headless uses approximate glyph advances. Exercise soft wraps
        // independently of the platform-specific break in the Chinese prompt.
        let long = prompt.repeat(12);
        for (value, height) in [
            ("", 18.),
            ("好的", 18.),
            (prompt, if width == 300. { 36. } else { 18. }),
            ("一\n二", 36.),
            ("一\n二\n三\n四\n五\n六", 72.),
            (long.as_str(), 72.),
            ("", 18.),
        ] {
            app.clear(field).unwrap();
            if value == prompt {
                app.press("预填").unwrap();
            } else {
                app.type_text(field, value).unwrap();
            }
            let row = bounds(&app, "id:detail-comment-row");
            let input = bounds(&app, field);
            let plus = bounds(&app, "引用任务书");
            let mode = bounds(&app, "评论模式");
            let send = bounds(&app, "发送评论");
            assert_eq!(row.origin.y.0 + row.size.height.0, 386.);
            assert_eq!(app.screen().input_text(field).unwrap(), Some(value));
            assert_eq!(row.origin.x.0, 14.);
            assert_eq!(row.size.width.0, width - 28.);
            for rect in [plus, input, mode, send] {
                assert!(
                    (rect.origin.y.0 + rect.size.height.0 / 2.
                        - row.origin.y.0
                        - row.size.height.0 / 2.)
                        .abs()
                        <= 1.
                );
            }
            assert_eq!(plus.size.width.0, 24.);
            assert_eq!(send.size.width.0, 25.);
            assert!(input.origin.x.0 >= plus.origin.x.0 + 24. + 6.);
            assert!(input.origin.x.0 + input.size.width.0 + 6. <= mode.origin.x.0);
            assert!(mode.origin.x.0 + mode.size.width.0 + 6. <= send.origin.x.0);
            assert!(send.origin.x.0 + 25. <= width - 22.);
            assert_eq!(
                input.size.height.0, height,
                "width {width}, draft {value:?}"
            );
        }
        app.type_text(field, "保留这段").unwrap();
        app.press("预填").unwrap();
        app.press("预填").unwrap();
        assert_eq!(
            app.screen().input_text(field).unwrap().unwrap(),
            format!("{prompt}\n保留这段")
        );
    }
}
