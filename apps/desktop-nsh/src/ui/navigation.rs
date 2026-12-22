use super::roster::RosterSelection;
use nsh_core::prelude::Signal;
#[derive(Clone, Copy)]
pub(crate) struct Locate(pub Signal<Option<(String, String)>>);
#[derive(Default)]
pub(crate) struct Visits {
    stack: Vec<RosterSelection>,
    cursor: usize,
}
impl Visits {
    pub fn record(&mut self, target: RosterSelection) {
        if self.stack.get(self.cursor) == Some(&target) {
            return;
        }
        self.stack.truncate(self.cursor + 1);
        self.stack.push(target);
        if self.stack.len() > 128 {
            self.stack.remove(0);
        }
        self.cursor = self.stack.len() - 1;
    }
    pub fn step(
        &mut self,
        back: bool,
        visible: impl Fn(&RosterSelection) -> bool,
    ) -> Option<RosterSelection> {
        let mut i = self.cursor;
        loop {
            i = if back { i.checked_sub(1)? } else { i + 1 };
            let row = self.stack.get(i)?;
            if visible(row) {
                self.cursor = i;
                return Some(row.clone());
            }
        }
    }
}
#[test]
fn history_drops_forward_branch_and_skips_hidden() {
    let mut v = Visits::default();
    let bot = |n: &str| RosterSelection::Bot(n.into());
    for id in ["a", "b", "c"] {
        v.record(bot(id));
    }
    assert_eq!(v.step(true, |r| r != &bot("b")), Some(bot("a")));
    assert_eq!(v.step(false, |r| r != &bot("b")), Some(bot("c")));
    v.step(true, |_| true);
    v.record(bot("new"));
    assert_eq!(v.step(false, |_| true), None);
}
