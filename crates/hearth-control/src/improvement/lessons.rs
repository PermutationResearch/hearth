//! Redaction and access propagation for experience lessons, as a pure core.
//!
//! Lesson storage stays disabled. No migration registers an
//! `improvement_lessons` table until this is wired to the journal and proven
//! by database tests, so nothing here stores or serves a lesson yet.
//!
//! A lesson ([`super::Lesson`]) is a paraphrase written from journal events of
//! one or more threads, and its text can carry what those events said. So:
//!
//! - **Access.** A lesson is readable only by a person who may view every
//!   source thread's machine. One unviewable source hides it, because showing
//!   it would disclose that source.
//! - **Redaction.** A redaction of any source after the lesson was written
//!   withdraws the lesson, because the paraphrase may hold the redacted text.
//!   It is never rewritten automatically: a person reviews it again from the
//!   redacted sources, and that writes a new lesson with new counts.
//! - **Fail closed.** A source that no longer exists or belongs to another
//!   team withdraws the lesson. So does a source that shows fewer redactions
//!   than recorded: the records are append-only, so that means corrupt input.
//!   Unknown means withdrawn.
//!
//! The inputs map to existing columns. A source is `thread_events (thread_id,
//! seq)`. Its redaction count is the number of `thread_event_redactions` rows
//! for it, whose `ordinal` runs 1..=n. Its team and machine are its thread's.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::EventRef;

/// The most source events one lesson may cite.
pub const MAX_SOURCES: usize = 64;

/// One source event as the lesson recorded it when it was written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DerivedFrom {
    pub event: EventRef,
    /// Its `thread_event_redactions` count at that time.
    pub redactions: u32,
}

/// One source event as the journal holds it now. An event that no longer
/// exists has no entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceNow {
    pub event: EventRef,
    pub team: Uuid,
    pub machine: Uuid,
    pub redactions: u32,
}

/// Why a lesson may not be used or shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Withdrawn {
    NoSources,
    TooManySources,
    DuplicateSource(EventRef),
    SourceGone(EventRef),
    OtherTeam(EventRef),
    /// Redacted after the lesson was written.
    SourceRedacted(EventRef),
    /// Fewer redactions than recorded, or two conflicting current states.
    Inconsistent(EventRef),
}

/// Whether a lesson may be used at all, before asking who reads it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    Usable,
    Withdrawn(Withdrawn),
}

/// A lesson of `team` written from `derived`, given its sources' current
/// state. The first reason found is reported.
pub fn standing(team: Uuid, derived: &[DerivedFrom], now: &[SourceNow]) -> Standing {
    use Withdrawn::*;
    if derived.is_empty() {
        return Standing::Withdrawn(NoSources);
    }
    if derived.len() > MAX_SOURCES {
        return Standing::Withdrawn(TooManySources);
    }
    let mut current: HashMap<EventRef, SourceNow> = HashMap::new();
    let mut conflicting: HashSet<EventRef> = HashSet::new();
    for source in now {
        if let Some(previous) = current.insert(source.event, *source)
            && previous != *source
        {
            conflicting.insert(source.event);
        }
    }
    let mut seen = HashSet::new();
    for d in derived {
        if !seen.insert(d.event) {
            return Standing::Withdrawn(DuplicateSource(d.event));
        }
        if conflicting.contains(&d.event) {
            return Standing::Withdrawn(Inconsistent(d.event));
        }
        let Some(source) = current.get(&d.event) else {
            return Standing::Withdrawn(SourceGone(d.event));
        };
        if source.team != team {
            return Standing::Withdrawn(OtherTeam(d.event));
        }
        match source.redactions.cmp(&d.redactions) {
            std::cmp::Ordering::Equal => {}
            std::cmp::Ordering::Greater => return Standing::Withdrawn(SourceRedacted(d.event)),
            std::cmp::Ordering::Less => return Standing::Withdrawn(Inconsistent(d.event)),
        }
    }
    Standing::Usable
}

/// Whether a reader may see the lesson: it is usable and every source's
/// machine is in `viewable`, the machines the reader holds a viewer, editor
/// or owner grant on (the same rule as the weekly report's).
pub fn readable(
    team: Uuid,
    derived: &[DerivedFrom],
    now: &[SourceNow],
    viewable: &HashSet<Uuid>,
) -> bool {
    standing(team, derived, now) == Standing::Usable
        && derived.iter().all(|d| {
            now.iter()
                .any(|s| s.event == d.event && viewable.contains(&s.machine))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn event(n: i64) -> EventRef {
        EventRef {
            thread_id: Uuid::from_u128(1 + (n as u128 % 3)),
            seq: n,
        }
    }

    fn team() -> Uuid {
        Uuid::from_u128(100)
    }

    fn machine(n: u128) -> Uuid {
        Uuid::from_u128(200 + n)
    }

    fn now(n: i64, m: u128, redactions: u32) -> SourceNow {
        SourceNow {
            event: event(n),
            team: team(),
            machine: machine(m),
            redactions,
        }
    }

    fn from(n: i64, redactions: u32) -> DerivedFrom {
        DerivedFrom {
            event: event(n),
            redactions,
        }
    }

    #[test]
    fn a_lesson_with_unchanged_sources_is_usable() {
        let derived = [from(1, 0), from(2, 1)];
        let current = [now(1, 0, 0), now(2, 1, 1)];
        assert_eq!(standing(team(), &derived, &current), Standing::Usable);
    }

    #[test]
    fn every_unsafe_source_state_withdraws_it() {
        use Withdrawn::*;
        let ok = now(1, 0, 0);
        let cases: [(&[DerivedFrom], Vec<SourceNow>, Withdrawn); 7] = [
            (&[], vec![ok], NoSources),
            (
                &[from(1, 0), from(1, 0)],
                vec![ok],
                DuplicateSource(event(1)),
            ),
            (&[from(1, 0), from(2, 0)], vec![ok], SourceGone(event(2))),
            (
                &[from(1, 0)],
                vec![SourceNow {
                    team: Uuid::from_u128(101),
                    ..ok
                }],
                OtherTeam(event(1)),
            ),
            (&[from(1, 0)], vec![now(1, 0, 1)], SourceRedacted(event(1))),
            (&[from(1, 2)], vec![now(1, 0, 1)], Inconsistent(event(1))),
            (
                &[from(1, 0)],
                vec![ok, now(1, 1, 0)],
                Inconsistent(event(1)),
            ),
        ];
        for (derived, current, why) in cases {
            assert_eq!(
                standing(team(), derived, &current),
                Standing::Withdrawn(why),
                "{why:?}"
            );
        }
        let many: Vec<DerivedFrom> = (0..=MAX_SOURCES as i64).map(|n| from(n, 0)).collect();
        let current: Vec<SourceNow> = (0..=MAX_SOURCES as i64).map(|n| now(n, 0, 0)).collect();
        assert_eq!(
            standing(team(), &many, &current),
            Standing::Withdrawn(TooManySources)
        );
    }

    #[test]
    fn one_unviewable_source_hides_a_usable_lesson() {
        let derived = [from(1, 0), from(2, 0)];
        let current = [now(1, 0, 0), now(2, 1, 0)];
        let both: HashSet<Uuid> = [machine(0), machine(1)].into();
        let one: HashSet<Uuid> = [machine(0)].into();
        assert!(readable(team(), &derived, &current, &both));
        assert!(!readable(team(), &derived, &current, &one));
    }

    #[test]
    fn a_redacted_source_hides_it_from_everyone() {
        let derived = [from(1, 0)];
        let current = [now(1, 0, 1)];
        let all: HashSet<Uuid> = [machine(0)].into();
        assert!(!readable(team(), &derived, &current, &all));
    }

    /// Up to six distinct sources, each on one of three machines, with its
    /// recorded count, plus a current count no lower than that.
    fn sources() -> impl Strategy<Value = Vec<(u128, u32, u32)>> {
        prop::collection::vec((0u128..3, 0u32..3, 0u32..2), 1..7)
    }

    proptest! {
        #[test]
        fn readable_means_unredacted_present_and_viewable(
            sources in sources(),
            viewable in prop::collection::hash_set(0u128..3, 0..4),
            gone in prop::option::of(0usize..6),
        ) {
            let derived: Vec<DerivedFrom> = sources.iter().enumerate()
                .map(|(n, &(_, at, _))| from(n as i64, at)).collect();
            let current: Vec<SourceNow> = sources.iter().enumerate()
                .filter(|(n, _)| Some(*n) != gone)
                .map(|(n, &(m, at, more))| now(n as i64, m, at + more)).collect();
            let viewable: HashSet<Uuid> = viewable.into_iter().map(machine).collect();
            // An independent statement of the rule.
            let expected = sources.iter().enumerate().all(|(n, &(m, _, more))| {
                Some(n) != gone && more == 0 && viewable.contains(&machine(m))
            });
            prop_assert_eq!(readable(team(), &derived, &current, &viewable), expected);
        }

        #[test]
        fn more_redaction_or_less_access_never_reveals_a_lesson(
            sources in sources(),
            viewable in prop::collection::hash_set(0u128..3, 0..4),
            pick in 0usize..6,
            revoke in 0u128..3,
        ) {
            let derived: Vec<DerivedFrom> = sources.iter().enumerate()
                .map(|(n, &(_, at, _))| from(n as i64, at)).collect();
            let current: Vec<SourceNow> = sources.iter().enumerate()
                .map(|(n, &(m, at, more))| now(n as i64, m, at + more)).collect();
            let viewable: HashSet<Uuid> = viewable.into_iter().map(machine).collect();
            let before = readable(team(), &derived, &current, &viewable);

            let mut redacted = current.clone();
            let i = pick % redacted.len();
            redacted[i].redactions += 1;
            prop_assert!(!readable(team(), &derived, &redacted, &viewable));

            let mut fewer = viewable.clone();
            fewer.remove(&machine(revoke));
            // Readable with fewer grants implies readable before.
            prop_assert!(!readable(team(), &derived, &current, &fewer) || before);
        }
    }
}
