use super::*;
use crate::rpc::usage::NativeCosts;
use crate::rpc::{QuotaHealth, QuotaWindowItem, UsageAttributionRow, UsageHeatmapCell};
use nsh_core::Color;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

fn sample_usage() -> UnifiedUsageState {
    UnifiedUsageState {
        quota_loading: false,
        quota_error: false,
        channels: vec![
            QuotaChannelCard {
                id: "codex".into(),
                name: "Codex CLI".into(),
                channel_id: "codex".into(),
                runtime_kind: "codex".into(),
                plan_tier: Some("Pro".into()),
                freshness: "live".into(),
                effective_availability_pct: Some(24),
                balance_display: None,
                currency: "USD".into(),
                health: QuotaHealth::Warn,
                summary_line: "剩余 24%".into(),
                windows: vec![
                    QuotaWindowItem {
                        id: "5h".into(),
                        label: "5h".into(),
                        window_kind: "rolling".into(),
                        remaining_pct: Some(24),
                        reset_countdown: "2h 10m".into(),
                        reset_at_iso: None,
                        detail_note: None,
                        health: QuotaHealth::Warn,
                        is_bottleneck: true,
                    },
                    QuotaWindowItem {
                        id: "weekly".into(),
                        label: "weekly".into(),
                        window_kind: "weekly".into(),
                        remaining_pct: Some(68),
                        reset_countdown: "4d".into(),
                        reset_at_iso: None,
                        detail_note: None,
                        health: QuotaHealth::Ok,
                        is_bottleneck: false,
                    },
                ],
            },
            QuotaChannelCard {
                id: "peer-anthropic".into(),
                name: "Anthropic".into(),
                channel_id: "anthropic".into(),
                runtime_kind: "peer".into(),
                plan_tier: Some("API".into()),
                freshness: "live".into(),
                effective_availability_pct: Some(82),
                balance_display: None,
                currency: "USD".into(),
                health: QuotaHealth::Ok,
                summary_line: "剩余 82%".into(),
                windows: vec![QuotaWindowItem {
                    id: "monthly".into(),
                    label: "monthly".into(),
                    window_kind: "monthly".into(),
                    remaining_pct: Some(82),
                    reset_countdown: "12d".into(),
                    reset_at_iso: None,
                    detail_note: None,
                    health: QuotaHealth::Ok,
                    is_bottleneck: true,
                }],
            },
        ],
        daily_points: vec![
            DailyActivityPoint {
                date: "2026-12-21".into(),
                short_label: "12-21".into(),
                total_tokens: 18_500,
                input_tokens: 14_000,
                output_tokens: 4_500,
                cache_read_tokens: 6_200,
                cost: NativeCosts::usd(145),
                priced: true,
                calls: 9,
                runtime_kind: "peer".into(),
            },
            DailyActivityPoint {
                date: "2026-12-24".into(),
                short_label: "12-24".into(),
                total_tokens: 42_000,
                input_tokens: 32_000,
                output_tokens: 10_000,
                cache_read_tokens: 15_000,
                cost: NativeCosts::usd(380),
                priced: true,
                calls: 22,
                runtime_kind: "codex".into(),
            },
        ],
        attribution: vec![UsageAttributionRow {
            label: "claude-sonnet".into(),
            sub_label: "Anthropic".into(),
            tokens: 60_500,
            cost: NativeCosts::usd(525),
            priced: true,
            share_pct: 74,
        }],
        heatmap: vec![
            UsageHeatmapCell {
                date: "2026-12-21".into(),
                level: 2,
                calls: 9,
                total_tokens: 18_500,
                cost: NativeCosts::usd(145),
                priced: true,
            },
            UsageHeatmapCell {
                date: "2026-12-24".into(),
                level: 4,
                calls: 22,
                total_tokens: 42_000,
                cost: NativeCosts::usd(380),
                priced: true,
            },
        ],
        total_tokens: 60_500,
        total_cost: NativeCosts::usd(525),
        priced: true,
        hourly: false,
        engines: vec!["peer".into(), "codex".into()],
        total_calls: 31,
        cache_hit_rate_pct: 46,
        data_source_note: String::new(),
    }
}

#[test]
fn usage_details_non_empty_preserves_state_zero_rebuilds_and_recolors_in_place() {
    static BUILDS: AtomicUsize = AtomicUsize::new(0);
    BUILDS.store(0, Ordering::SeqCst);

    #[component]
    fn UsageDetailsHarness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let facet = signal(0usize);
        let data = signal(sample_usage());
        view()
            .w(px(1120.0))
            .h(px(1200.0))
            .flex_col()
            .child(
                crate::ui::controls::PeerButton::ghost(theme, "flip-theme")
                    .on_press(move || theme.update(|t| *t = t.toggle()))
                    .build()
                    .test_id("ud-flip-theme"),
            )
            .child(dynamic(move || {
                let u = data.get();
                let heat = u.heatmap.clone();
                let facet_idx = facet.get();
                nsh_core::element::untracked(|| {
                    BUILDS.fetch_add(1, Ordering::SeqCst);
                    usage_details(theme, true, u, heat, facet, facet_idx)
                })
            }))
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<UsageDetailsHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = nsh_core::geometry::size(px(1120.0), px(1200.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).expect("start");
    app.set_viewport(nsh_core::geometry::size(px(1120.0), px(1200.0)))
        .expect("viewport");
    app.wait_for("id:usage-chart-detail-strip")
        .expect("chart detail strip");
    app.wait_for("id:usage-heatmap-detail-strip")
        .expect("heatmap detail strip");
    app.wait_for("id:quota-card-codex").expect("quota card");

    assert_eq!(
        BUILDS.load(Ordering::SeqCst),
        1,
        "initial usage_details build"
    );

    // Mutate inner stateful controls before flipping theme:
    // 1) collapse codex quota card; 2) switch chart metric to Tokens;
    // 3) select earlier daily bar (2026-12-21); 4) select earlier heatmap day (2026-12-21).
    app.press("id:quota-toggle-codex").unwrap();
    app.press("label:Tokens").unwrap();
    app.press("label:2026-12-21 bar").unwrap();
    app.press("label:2026-12-21 · 9 calls").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();

    let quota_id = app.screen().id("id:quota-card-codex").unwrap();
    let chart_strip_id = app.screen().id("id:usage-chart-detail-strip").unwrap();
    let heat_strip_id = app.screen().id("id:usage-heatmap-detail-strip").unwrap();
    let heat_card_id = app.screen().id("id:usage-heatmap-card").unwrap();

    let assert_state_and_palette = |app: &nsh_testing::Headless, theme: FrostTheme| {
        let p = theme.palette();
        // Zero rebuilds of usage_details and identical NodeIds across theme flips.
        assert_eq!(
            BUILDS.load(Ordering::SeqCst),
            1,
            "{theme:?}: zero detail rebuilds"
        );
        assert_eq!(app.screen().id("id:quota-card-codex").unwrap(), quota_id);
        assert_eq!(
            app.screen().id("id:usage-chart-detail-strip").unwrap(),
            chart_strip_id
        );
        assert_eq!(
            app.screen().id("id:usage-heatmap-detail-strip").unwrap(),
            heat_strip_id
        );
        assert_eq!(
            app.screen().id("id:usage-heatmap-card").unwrap(),
            heat_card_id
        );

        // Inner interactive selections survived theme flip.
        assert!(
            !app.screen().shows("2h 10m"),
            "{theme:?}: codex card windows must remain collapsed"
        );
        assert!(
            app.screen().shows("12d"),
            "{theme:?}: peer-anthropic card window must remain expanded"
        );
        assert!(
            app.screen()
                .accessibility_state("label:Tokens")
                .unwrap()
                .selected,
            "{theme:?}: Tokens metric must remain selected"
        );
        let date_hits = app
            .screen()
            .texts()
            .iter()
            .filter(|t| t.contains("2026-12-21 · 9 次调用"))
            .count();
        assert_eq!(
            date_hits,
            2,
            "{theme:?}: both chart & heatmap detail strips must stay on 2026-12-21: {:?}",
            app.screen().texts()
        );

        // Rendered surface & text colors track current theme.
        for sel in [
            "id:usage-chart-detail-strip",
            "id:usage-heatmap-detail-strip",
        ] {
            assert_eq!(
                app.screen()
                    .view_style(sel)
                    .unwrap()
                    .unwrap()
                    .background_color,
                Some(Color::from(p.paper_sunken).0),
                "{theme:?} {sel} bg"
            );
        }
        for sel in ["id:quota-card-codex", "id:usage-heatmap-card"] {
            assert_eq!(
                app.screen()
                    .view_style(sel)
                    .unwrap()
                    .unwrap()
                    .background_color,
                Some(Color::from(p.paper_raised).0),
                "{theme:?} {sel} bg"
            );
        }
        assert_eq!(
            app.screen()
                .span_style("text:渠道额度与月度预算")
                .unwrap()
                .color,
            Color::from(p.graphite_base),
            "{theme:?} heading color"
        );
        assert_eq!(
            app.screen()
                .span_style("text:每日活跃热力图")
                .unwrap()
                .color,
            Color::from(p.graphite_base),
            "{theme:?} heatmap heading color"
        );
        assert_eq!(
            app.screen().span_style("text:claude-sonnet").unwrap().color,
            Color::from(p.graphite_base),
            "{theme:?} attribution row color"
        );
    };

    assert_state_and_palette(&app, FrostTheme::Paper);

    app.press("id:ud-flip-theme").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_state_and_palette(&app, FrostTheme::Obsidian);

    app.press("id:ud-flip-theme").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_state_and_palette(&app, FrostTheme::Paper);
}
