//! A conversation owns one projection. NSH reports measured page coordinates in
//! the layout commit, including movement of ancestors and native list scrolling.
//! Only mounted cells participate, never estimated heights or transcript ratios.
use super::*;
use nsh_core::element::{Owner, element_ref, watch_measure};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq)]
struct Cell {
    index: usize,
    top: f32,
    bottom: f32,
}

#[derive(Clone, Copy)]
pub(in crate::ui::conversation) struct Viewport {
    owner: Owner,
    serial: Stored<u64>,
    cells: Signal<BTreeMap<u64, Cell>>,
    origin: Signal<f32>,
    scroll: Signal<Option<ScrollEvent>>,
    dock: Option<super::super::message_list::DockHeight>,
}

impl Viewport {
    pub(in crate::ui::conversation) fn install(list: ElementRef) {
        let origin = signal(0.);
        let scroll = signal(None);
        watch_measure(move || list.node(), move |m, _| origin.set(m.page.y.0));
        watch_scroll(move || list.node(), move |e| scroll.set(Some(*e)));
        provide_context(Self {
            owner: Owner::current(),
            serial: stored(0),
            cells: signal(BTreeMap::new()),
            origin,
            scroll,
            dock: use_context(),
        });
    }

    pub(in crate::ui::conversation) fn track(self, at: Position) -> ElementRef {
        let row = element_ref();
        let serial = self.serial.get();
        self.serial.with(|next| *next += 1);
        let extent = signal(None);
        watch_measure(
            move || row.node(),
            move |m, _| {
                extent.set(Some((m.page.y.0, m.page.y.0 + m.frame.size.height.0)));
            },
        );
        // A keyed cell may acquire a different index without moving even a pixel.
        effect(move || {
            let index = at.index();
            if let Some((top, bottom)) = extent.get() {
                self.cells.update(|cells| {
                    cells.insert(serial, Cell { index, top, bottom });
                });
            }
        });
        cleanup(move || {
            if self.owner.is_live() {
                self.cells.update(|cells| {
                    cells.remove(&serial);
                });
            }
        });
        row
    }

    pub(super) fn reading(self, turns: &[TurnEntry]) -> Option<usize> {
        let last = turns.len().checked_sub(1)?;
        let scroll = self.scroll.get()?;
        let height = scroll.size.height.0;
        if height <= 0. {
            return None;
        }
        if scroll.content_size.height.0 - height - scroll.offset.y.0 <= 1. {
            return Some(last);
        }
        if scroll.offset.y.0 <= 1. {
            return Some(0);
        }
        let top = crate::ui::theme::CARD_HEADER_HEIGHT + crate::ui::surface_effects::HEADER_FADE;
        let bottom = self.dock.map_or(0., |d| d.0.get());
        let line = self.origin.get() + top + (height - top - bottom).max(0.) * 0.42;
        self.cells.with(|cells| {
            let mut nearest = None;
            let mut distance = f32::INFINITY;
            for cell in cells.values() {
                let next = turns.partition_point(|t| t.message_index <= cell.index);
                let Some(i) = next.checked_sub(1) else {
                    continue;
                };
                if turns[i].message_index == cell.index {
                    let d = (cell.top - line).abs();
                    if d < distance {
                        nearest = Some(i);
                        distance = d;
                    }
                } else if cell.top <= line && line < cell.bottom {
                    // The prompt may already have been virtualized away.
                    return Some(i);
                }
            }
            nearest
        })
    }
}
