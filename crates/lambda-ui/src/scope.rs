//! The recall scope as the scope editor shows it: one row for every strip
//! (also strips added later), one row per strip, one column per parameter
//! group, and the FX rules as a list.
//!
//! A scene's scope and the show's recall safes have the same form, so one
//! editor serves both.

use lambda_model::{FxId, GroupSet, ParamGroup, RecallScope, ScopeRule, StripRef, StripSet};

/// A recall scope as a grid of strips and parameter groups, and its FX
/// rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeGrid {
    all: GroupSet,
    strips: Vec<(StripRef, GroupSet)>,
    /// Each FX rule: the instance and whether the scope holds its values.
    fx: Vec<(FxId, bool)>,
}

/// The groups for which `keep` is true.
fn groups(keep: impl Fn(ParamGroup) -> bool) -> GroupSet {
    ParamGroup::ALL
        .into_iter()
        .filter(|group| keep(*group))
        .collect()
}

impl ScopeGrid {
    /// The grid of `scope`.
    pub fn new(scope: &RecallScope) -> Self {
        let mut grid = Self::default();
        for rule in &scope.0 {
            match &rule.strips {
                StripSet::All => {
                    grid.all = groups(|g| grid.all.contains(g) || rule.groups.contains(g));
                }
                StripSet::Only(strips) => {
                    for strip in strips {
                        let own = grid.own(*strip);
                        grid.put(
                            *strip,
                            groups(|g| own.contains(g) || rule.groups.contains(g)),
                        );
                    }
                }
                StripSet::Fx(fx) => {
                    grid.fx
                        .push((*fx, rule.groups.contains(ParamGroup::Inserts)));
                }
            }
        }
        grid
    }

    /// The FX rules in scope order: each instance, and true if the scope
    /// holds its values (false: it holds none of them).
    pub fn fx_rules(&self) -> &[(FxId, bool)] {
        &self.fx
    }

    /// Removes the FX rule of `fx`: the strip rules decide for it again.
    pub fn remove_fx(&mut self, fx: FxId) {
        self.fx.retain(|(listed, _)| *listed != fx);
    }

    /// The groups that hold for every strip.
    pub fn all(&self) -> GroupSet {
        self.all
    }

    /// The groups listed for `strip` alone.
    pub fn own(&self, strip: StripRef) -> GroupSet {
        self.strips
            .iter()
            .find(|(listed, _)| *listed == strip)
            .map_or(GroupSet::EMPTY, |(_, set)| *set)
    }

    /// True if the scope holds `group` of `strip`.
    pub fn holds(&self, strip: StripRef, group: ParamGroup) -> bool {
        self.all.contains(group) || self.own(strip).contains(group)
    }

    /// Turns `group` on or off for every strip.
    pub fn toggle_all(&mut self, group: ParamGroup) {
        let all = self.all;
        self.all = groups(|g| all.contains(g) != (g == group));
    }

    /// Turns `group` on or off for `strip`. No change while the group
    /// holds for every strip.
    pub fn toggle(&mut self, strip: StripRef, group: ParamGroup) {
        if self.all.contains(group) {
            return;
        }
        let own = self.own(strip);
        self.put(strip, groups(|g| own.contains(g) != (g == group)));
    }

    /// The scope: one rule for every strip, then one rule per set of
    /// groups that strips list beyond it, in strip order, then the FX
    /// rules.
    pub fn scope(&self) -> RecallScope {
        let mut rules = Vec::new();
        if self.all != GroupSet::EMPTY {
            rules.push(ScopeRule {
                strips: StripSet::All,
                groups: self.all,
            });
        }
        let mut extra: Vec<(GroupSet, Vec<StripRef>)> = Vec::new();
        for (strip, own) in &self.strips {
            let beyond = groups(|g| own.contains(g) && !self.all.contains(g));
            if beyond == GroupSet::EMPTY {
                continue;
            }
            match extra.iter_mut().find(|(set, _)| *set == beyond) {
                Some((_, strips)) => strips.push(*strip),
                None => extra.push((beyond, vec![*strip])),
            }
        }
        rules.extend(extra.into_iter().map(|(groups, strips)| ScopeRule {
            strips: StripSet::Only(strips),
            groups,
        }));
        rules.extend(self.fx.iter().map(|(fx, holds)| ScopeRule {
            strips: StripSet::Fx(*fx),
            groups: if *holds {
                GroupSet::INSERTS
            } else {
                GroupSet::EMPTY
            },
        }));
        RecallScope(rules)
    }

    fn put(&mut self, strip: StripRef, set: GroupSet) {
        match self.strips.iter_mut().find(|(listed, _)| *listed == strip) {
            Some((_, own)) => *own = set,
            None => self.strips.push((strip, set)),
        }
    }
}

#[cfg(test)]
mod tests {
    use lambda_model::{BusId, ChannelId};
    use uuid::Uuid;

    use super::*;

    /// The editor reads any scope, shows the groups that every strip has
    /// as covering each strip, and writes a scope that recalls the same
    /// cells: strips with equal extra groups share one rule.
    #[test]
    fn grid_reads_edits_and_writes_scopes() {
        let kick = StripRef::Channel(ChannelId(Uuid::from_u128(1)));
        let vox = StripRef::Channel(ChannelId(Uuid::from_u128(2)));
        let main = StripRef::Bus(BusId(Uuid::from_u128(3)));
        let only = |strips: Vec<StripRef>, list: &[ParamGroup]| ScopeRule {
            strips: StripSet::Only(strips),
            groups: list.iter().copied().collect(),
        };
        let scope = RecallScope(vec![
            ScopeRule {
                strips: StripSet::All,
                groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
            },
            only(vec![kick], &[ParamGroup::Inserts]),
            only(vec![vox, kick], &[ParamGroup::Pan, ParamGroup::FaderMute]),
        ]);
        let mut grid = ScopeGrid::new(&scope);
        assert!(
            grid.holds(main, ParamGroup::FaderMute),
            "the all rule covers every strip"
        );
        assert!(grid.holds(kick, ParamGroup::Inserts) && grid.holds(kick, ParamGroup::Pan));
        assert!(!grid.holds(vox, ParamGroup::Inserts));

        // A strip cell under an all-strips group does not change.
        grid.toggle(vox, ParamGroup::FaderMute);
        assert!(grid.holds(vox, ParamGroup::FaderMute));
        grid.toggle(vox, ParamGroup::Inserts);
        grid.toggle(main, ParamGroup::Sends);
        assert_eq!(
            grid.scope(),
            RecallScope(vec![
                ScopeRule {
                    strips: StripSet::All,
                    groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
                },
                only(vec![kick, vox], &[ParamGroup::Inserts, ParamGroup::Pan]),
                only(vec![main], &[ParamGroup::Sends]),
            ])
        );

        // Turning an all-strips group off keeps the strips' own groups.
        grid.toggle_all(ParamGroup::FaderMute);
        let written = ScopeGrid::new(&grid.scope());
        assert!(written.holds(kick, ParamGroup::FaderMute));
        assert!(!written.holds(main, ParamGroup::FaderMute));
        assert_eq!(written.all(), GroupSet::EMPTY);
    }
}
