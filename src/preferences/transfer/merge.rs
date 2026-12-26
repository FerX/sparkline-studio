//! The preview and publication consume the same per-item decisions.
use super::{archive::*, Outcome, INVALID};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum Mode {
    #[default]
    Merge,
    Replace,
    Custom,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Choice {
    Local,
    Incoming,
    Both,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    New,
    Same,
    Conflict,
}
pub struct Row {
    pub local: Option<usize>,
    pub kind: Kind,
    pub choice: Choice,
    pub alternate: Option<String>,
    pub parent: Option<usize>,
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Stats {
    pub local: usize,
    pub incoming: usize,
    pub new: usize,
    pub conflicts: usize,
    pub add: usize,
    pub overwrite: usize,
    pub remove: usize,
}
impl Stats {
    pub fn changes(&self) -> usize {
        self.add + self.overwrite + self.remove
    }
}
pub struct Plan {
    pub incoming: Bundle,
    pub selected: Mask,
    pub mode: Mode,
    pub rows: Vec<Row>,
    base: [Stats; COUNT],
    pub(super) protected: [usize; COUNT],
}
impl Item {
    pub fn library(&self) -> bool {
        self.group == MATERIALS && self.scope.is_empty()
    }
    fn may_duplicate(&self) -> bool {
        matches!(self.group, PRESETS | MACROS)
            || self.group == MATERIALS && !self.library()
            || self.group == POSITIONS && self.name != "@parking"
    }
}
impl Plan {
    pub fn new(local: &Bundle, incoming: Bundle) -> Self {
        let mut map = BTreeMap::new();
        let mut base = [Stats::default(); COUNT];
        for (i, item) in local.items.iter().enumerate() {
            map.insert(item.key(), i);
            base[item.group].local += 1;
        }
        let mut reserved: BTreeSet<_> = map
            .keys()
            .cloned()
            .chain(incoming.items.iter().map(Item::key))
            .collect();
        let libraries: BTreeMap<_, _> = incoming
            .items
            .iter()
            .enumerate()
            .filter(|(_, e)| e.library() && !map.contains_key(&e.key()))
            .map(|(i, e)| (e.name.as_str(), i))
            .collect();
        let rows = incoming
            .items
            .iter()
            .map(|item| {
                let index = map.get(&item.key()).copied();
                let stat = &mut base[item.group];
                stat.incoming += 1;
                let kind = match index {
                    Some(i) if local.items[i] == *item => Kind::Same,
                    Some(_) => {
                        stat.conflicts += 1;
                        Kind::Conflict
                    }
                    None => {
                        stat.new += 1;
                        Kind::New
                    }
                };
                let alternate = if kind == Kind::Conflict && item.may_duplicate() {
                    let prefix: String = item.name.chars().take(62).collect();
                    (1..=8193).find_map(|i| {
                        let name = if i == 1 {
                            format!("{prefix} (backup)")
                        } else {
                            format!("{prefix} (backup {i})")
                        };
                        reserved
                            .insert((item.group, item.key().1, name.to_lowercase()))
                            .then_some(name)
                    })
                } else {
                    None
                };
                Row {
                    local: index,
                    kind,
                    choice: if kind == Kind::New {
                        Choice::Incoming
                    } else {
                        Choice::Local
                    },
                    alternate,
                    parent: if item.group == MATERIALS {
                        libraries.get(item.scope.as_str()).copied()
                    } else {
                        None
                    },
                }
            })
            .collect();
        let selected = std::array::from_fn(|i| incoming.included[i] && DEFAULT[i]);
        Self {
            incoming,
            selected,
            mode: Mode::Merge,
            rows,
            base,
            protected: [0; COUNT],
        }
    }
    fn choice(&self, r: &Row) -> Choice {
        match self.mode {
            Mode::Replace => Choice::Incoming,
            Mode::Merge if r.kind == Kind::New => Choice::Incoming,
            Mode::Merge => Choice::Local,
            Mode::Custom
                if r.parent
                    .is_some_and(|p| self.rows[p].choice == Choice::Local) =>
            {
                Choice::Local
            }
            Mode::Custom => r.choice,
        }
    }
    pub fn stats(&self) -> [Stats; COUNT] {
        let mut out = self.base;
        for (i, s) in out.iter_mut().enumerate() {
            if self.mode == Mode::Replace && self.selected[i] {
                s.remove = s.local + s.new - s.incoming - self.protected[i];
            }
        }
        for (r, item) in self.rows.iter().zip(&self.incoming.items) {
            if self.selected[item.group] {
                let s = &mut out[item.group];
                match (self.choice(r), r.kind) {
                    (Choice::Both, _) | (Choice::Incoming, Kind::New) => s.add += 1,
                    (Choice::Incoming, Kind::Conflict) => s.overwrite += 1,
                    _ => {}
                }
            }
        }
        out
    }
    pub fn result(&self, local: &Bundle) -> Outcome<Bundle> {
        let mut next = local.clone();
        let replace = self.mode == Mode::Replace;
        if replace {
            next.items.retain(|e| !self.selected[e.group])
        }
        for (r, item) in self.rows.iter().zip(&self.incoming.items) {
            if !self.selected[item.group] {
                continue;
            }
            match self.choice(r) {
                Choice::Local => continue,
                Choice::Incoming if !replace && r.local.is_some() => {
                    next.items[r.local.unwrap()] = item.clone()
                }
                Choice::Incoming => next.items.push(item.clone()),
                Choice::Both => {
                    let mut duplicate = item.clone();
                    duplicate.name = r.alternate.clone().ok_or(INVALID)?;
                    next.items.push(duplicate)
                }
            }
        }
        Ok(next)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conflicts_keep_overwrite_rename_and_respect_unselected_groups() {
        let item = |name: &str, n: u8| Item::new(PRESETS, "code-qr", name, n).unwrap();
        let l = Bundle {
            included: DEFAULT,
            items: vec![item("A", 1), item("B", 2), item("A (backup)", 4)],
        };
        let incoming = Bundle {
            included: DEFAULT,
            items: vec![item("A", 3), item("C", 5)],
        };
        let mut plan = Plan::new(&l, incoming);
        assert_eq!(plan.stats()[PRESETS].changes(), 1);
        assert_eq!(plan.result(&l).unwrap().items[0], l.items[0]);
        plan.mode = Mode::Replace;
        assert_eq!(plan.stats()[PRESETS].remove, 2);
        assert_eq!(plan.result(&l).unwrap(), plan.incoming);
        plan.mode = Mode::Custom;
        plan.rows[0].choice = Choice::Both;
        assert_eq!(plan.result(&l).unwrap().items[3], item("A (backup 2)", 3));
        plan.selected[PRESETS] = false;
        assert_eq!(plan.result(&l).unwrap(), l);
    }
}
