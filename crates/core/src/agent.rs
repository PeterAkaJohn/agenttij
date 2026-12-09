//! The unit the sidebar tracks: one coding agent, in one pane, in one session.

use std::collections::BTreeMap;

/// What an agent is doing.
///
/// The variant order is the sidebar's sort order, deliberately: whatever wants
/// your attention belongs at the top of the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// Blocked on you — a permission prompt, or a question.
    NeedsInput,
    /// Finished its turn since anyone last had it on screen: work waiting to be
    /// read. Never written by the hook - it is `Done` and what the sidebar saw
    /// (`mark_unread`).
    Unread,
    /// Working.
    Running,
    /// Finished its turn and is waiting for the next instruction.
    Done,
    /// Started, but has not reported anything since.
    Idle,
    /// Found by process name, with no hook reporting on it.
    #[default]
    Unknown,
    /// Not an agent at all — a pane in the workspace, listed so it can be
    /// switched to. A shell you just opened lives here until it reports.
    Pane,
}

impl Status {
    /// Parses the state word written by `plugins/agenttij/hooks/agenttij-state.sh`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "needs-input" => Some(Self::NeedsInput),
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "idle" => Some(Self::Idle),
            _ => None,
        }
    }

    /// What a program said of itself, through Zellij: the states of its
    /// records (OSC 7501), several when it reports subtasks. The most urgent
    /// wins, which is the sidebar's order. A program that failed has finished
    /// its turn as far as anyone waiting on it is concerned, so `error` reads
    /// as done.
    pub fn from_program(states: &[&str]) -> Option<Self> {
        states
            .iter()
            .filter_map(|state| match *state {
                "blocked" => Some(Self::NeedsInput),
                "working" => Some(Self::Running),
                "done" | "error" => Some(Self::Done),
                "idle" => Some(Self::Idle),
                _ => None,
            })
            .min()
    }

    /// The word the hook writes, which is also what [`Status::parse`] reads.
    pub fn word(self) -> &'static str {
        match self {
            Self::NeedsInput => "needs-input",
            Self::Running => "running",
            Self::Unread | Self::Done => "done",
            Self::Idle | Self::Unknown | Self::Pane => "idle",
        }
    }

    pub fn glyph(self) -> char {
        match self {
            Self::NeedsInput => '⚠',
            // The half circle filled in: finished, and not looked at yet.
            Self::Unread => '●',
            Self::Running => '◐',
            Self::Done => '✓',
            Self::Idle => '○',
            Self::Unknown => '?',
            Self::Pane => '·',
        }
    }
}

/// What a line in the sidebar stands for. Indentation is `depth`; this is what
/// a key press means when the cursor is on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// Every row sharing a project, on one line. Not an agent at all — it stands
    /// for the rows underneath it, and carries the worst status among them.
    Project { folded: bool },
    /// An agent, or a pane standing in for one until something reports.
    #[default]
    Row,
    /// One pane of a row, listed underneath it while the row is open. `last`
    /// closes the branch off — the difference between `├` and `└`, which is what
    /// tells you where a row ends without counting.
    Pane { last: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Agent {
    pub session: String,
    pub pane: u32,
    pub status: Status,
    /// Unix seconds of the last state report. `0` when discovered by process
    /// name, since we have no idea how long it has been there.
    pub reported_at: u64,
    /// Directory the agent is working in. Empty when discovered.
    pub cwd: String,
    /// The project `cwd` sits in: the git root above it, or `cwd` itself outside
    /// a repository. Written by the hook, which can afford the `git` call once
    /// when an agent reports — the sidebar cannot afford one per row per tick.
    pub root: String,
    /// The machine the agent runs on. Empty is this one; state read over ssh is
    /// tagged with the host it came from as it is read.
    pub host: String,
    /// Lines added and removed in the work tree and not committed, new files
    /// included, as the hook counted them when the agent last finished: what
    /// there is to review. `None` outside a repository, with nothing changed, or
    /// while the agent is still working.
    pub changes: Option<(u32, u32)>,
    /// What brings this agent's conversation back, `claude --resume <id>`, as
    /// the hook was told. Empty when it was not.
    pub resume: String,
    /// Short name from the pane's title, for entries that have no cwd to name
    /// them — a plain pane, or an agent found by process name.
    pub title: String,
    /// How many panes this row owns, counting the agent. Shown when it is more
    /// than one, so a row with an editor behind it does not look bare.
    pub panes: usize,
    /// Indentation only. What a line *is* — and so what a key does to it — is
    /// `kind`; depth just says how far in to draw it.
    pub depth: usize,
    pub kind: Kind,
}

impl Agent {
    /// Identity of the pane this agent runs in. Two reports with the same key
    /// are the same agent.
    pub fn key(&self) -> (&str, &str, u32) {
        (self.host.as_str(), self.session.as_str(), self.pane)
    }

    /// Short name for the list: the working directory's basename, then the
    /// pane's title, and the session name only as a last resort.
    pub fn label(&self) -> &str {
        self.cwd
            .rsplit('/')
            .find(|part| !part.is_empty())
            .or(Some(self.title.as_str()).filter(|title| !title.is_empty()))
            .unwrap_or(&self.session)
    }
}

/// Agents that have just become blocked on you.
///
/// Compares two snapshots rather than reacting to every scan, so a notification
/// fires once when an agent starts waiting — not once a second for as long as it
/// keeps waiting.
pub fn newly_blocked<'a>(previous: &[Agent], current: &'a [Agent]) -> Vec<&'a Agent> {
    current
        .iter()
        .filter(|agent| agent.status == Status::NeedsInput)
        .filter(|agent| {
            previous
                .iter()
                .find(|before| before.key() == agent.key())
                .is_none_or(|before| before.status != Status::NeedsInput)
        })
        .collect()
}

/// Agents that have just finished a turn: reported done, where the report
/// before said working or waiting. Not one that was done before anyone was
/// watching - a sidebar starting up would otherwise announce every finished
/// agent on the machine at once.
pub fn newly_finished<'a>(previous: &[Agent], current: &'a [Agent]) -> Vec<&'a Agent> {
    current
        .iter()
        .filter(|agent| agent.status == Status::Done)
        .filter(|agent| {
            previous
                .iter()
                .find(|before| before.key() == agent.key())
                .is_some_and(|before| matches!(before.status, Status::Running | Status::NeedsInput))
        })
        .collect()
}

/// Turns every finished agent nobody has looked at since into `Unread`.
///
/// `seen` is when each row was last on screen with someone attached, by session
/// and primary pane. A row on another machine keeps no such record here, so it
/// stays `Done`; and one that finished again after being seen is unread again.
pub fn mark_unread(agents: &mut [Agent], seen: &BTreeMap<(String, u32), u64>) {
    for agent in agents
        .iter_mut()
        .filter(|agent| agent.status == Status::Done && agent.host.is_empty())
    {
        let looked = seen.get(&(agent.session.clone(), agent.pane)).copied();
        if agent.reported_at > looked.unwrap_or(0) {
            agent.status = Status::Unread;
        }
    }
}

/// Orders the list: this session first, then by attention needed, then by pane.
///
/// The last key matters more than it looks. Rows must not move under the cursor
/// while you are using the sidebar, and two things would otherwise shuffle them:
/// Zellij hands us panes in a `HashMap`, whose iteration order is not stable
/// between updates, and ordering by recency would lift a row the moment its
/// agent reported — including the one you just pressed Enter on. Sorting by pane
/// id pins every row that is not actually changing status. Recency is still
/// visible, in the age column.
pub fn sort_for_display(agents: &mut [Agent], current_session: &str) {
    agents.sort_by(|left, right| {
        let key = |agent: &Agent| {
            (
                agent.session != current_session,
                agent.status,
                agent.session.clone(),
                agent.pane,
            )
        };
        key(left).cmp(&key(right))
    });
}

/// The row that should take the slot when a row closes: the next one down, or
/// the last one above it if the closed row was at the bottom.
///
/// Rows only, and only in this session — a pane listed underneath an opened row
/// is not somewhere to land, and a row in another session cannot take a slot
/// here, since its panes belong to that session.
pub fn row_after<'a>(agents: &'a [Agent], current_session: &str, pane: u32) -> Option<&'a Agent> {
    let at = agents
        .iter()
        .position(|agent| agent.session == current_session && agent.pane == pane)?;
    let is_row = |agent: &&Agent| {
        agent.kind == Kind::Row && agent.session == current_session && agent.pane != pane
    };

    agents[at + 1..]
        .iter()
        .find(is_row)
        .or_else(|| agents[..at].iter().rev().find(is_row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(status: Status, reported_at: u64, cwd: &str) -> Agent {
        Agent {
            session: "sess".into(),
            pane: 1,
            status,
            reported_at,
            cwd: cwd.into(),
            panes: 1,
            ..Agent::default()
        }
    }

    fn row(session: &str, pane: u32, kind: Kind) -> Agent {
        Agent {
            session: session.into(),
            pane,
            kind,
            ..agent(Status::Idle, 0, "/x")
        }
    }

    #[test]
    fn a_closed_row_hands_the_slot_to_the_one_below_it() {
        let rows = [
            row("here", 1, Kind::Row),
            row("here", 2, Kind::Row),
            row("here", 7, Kind::Pane { last: true }), // a pane of row 2, not a row of its own
            row("here", 3, Kind::Row),
            row("other", 4, Kind::Row), // another session cannot take our slot
        ];

        assert_eq!(row_after(&rows, "here", 1).map(|row| row.pane), Some(2));
        assert_eq!(
            row_after(&rows, "here", 2).map(|row| row.pane),
            Some(3),
            "the pane listed under it is skipped"
        );
        // The bottom row falls back up rather than nowhere.
        assert_eq!(row_after(&rows, "here", 3).map(|row| row.pane), Some(2));
        assert_eq!(row_after(&rows[..1], "here", 1), None, "nothing left");
        assert_eq!(row_after(&rows, "here", 99), None);
    }

    #[test]
    fn label_is_the_cwd_basename() {
        assert_eq!(
            agent(Status::Idle, 0, "/home/pp/personal/agenttij").label(),
            "agenttij"
        );
        assert_eq!(agent(Status::Idle, 0, "/home/pp/x/").label(), "x");
    }

    #[test]
    fn label_falls_back_to_the_pane_title_then_the_session() {
        let mut pane = agent(Status::Pane, 0, "");
        pane.title = "nvim".into();
        assert_eq!(pane.label(), "nvim");

        assert_eq!(agent(Status::Unknown, 0, "").label(), "sess");
    }

    #[test]
    fn a_plain_pane_sorts_below_every_agent() {
        let mut plain = agent(Status::Pane, 900, "/shell");
        plain.title = "zsh".into();
        let mut agents = vec![plain, agent(Status::Idle, 1, "/idle")];

        sort_for_display(&mut agents, "sess");
        assert_eq!(agents[0].label(), "idle");
    }

    fn at_pane(status: Status, pane: u32, cwd: &str) -> Agent {
        Agent {
            pane,
            ..agent(status, 100, cwd)
        }
    }

    #[test]
    fn only_fresh_blocks_are_reported() {
        let waiting = at_pane(Status::NeedsInput, 1, "/a");
        let working = at_pane(Status::Running, 2, "/b");

        let before = vec![working.clone()];
        let after = vec![waiting.clone(), working.clone()];
        let still = vec![waiting.clone()];
        let none = vec![working.clone()];

        // First time it blocks: reported.
        let fresh = newly_blocked(&before, &after);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].label(), "a");

        // Still blocked on the next scan: not reported again.
        assert_eq!(newly_blocked(&still, &still).len(), 0);

        // Nothing blocked at all.
        assert_eq!(newly_blocked(&none, &none).len(), 0);
    }

    #[test]
    fn a_finished_turn_is_reported_once_and_only_after_work() {
        let working = vec![at_pane(Status::Running, 1, "/a")];
        let done = vec![at_pane(Status::Done, 1, "/a")];
        assert_eq!(newly_finished(&working, &done).len(), 1);
        assert_eq!(
            newly_finished(&done, &done).len(),
            0,
            "still done is not news"
        );
        assert_eq!(
            newly_finished(&[], &done).len(),
            0,
            "done before anyone was looking"
        );
        let waiting = vec![at_pane(Status::NeedsInput, 1, "/a")];
        assert_eq!(
            newly_finished(&waiting, &done).len(),
            1,
            "answered, then finished"
        );
    }

    /// An agent that answers and blocks again is worth a second mention.
    #[test]
    fn blocking_again_after_working_is_reported_again() {
        let before = vec![at_pane(Status::Running, 1, "/a")];
        let after = vec![at_pane(Status::NeedsInput, 1, "/a")];

        assert_eq!(newly_blocked(&before, &after).len(), 1);
    }

    #[test]
    fn attention_sorts_first() {
        let mut agents = vec![
            at_pane(Status::Running, 1, "/a"),
            at_pane(Status::NeedsInput, 2, "/b"),
            at_pane(Status::Done, 3, "/c"),
            at_pane(Status::Unread, 4, "/d"),
        ];
        sort_for_display(&mut agents, "sess");
        let labels: Vec<&str> = agents.iter().map(Agent::label).collect();
        assert_eq!(
            labels,
            vec!["b", "d", "a", "c"],
            "finished work you have not read is next"
        );
    }

    #[test]
    fn finished_work_is_unread_until_someone_has_seen_it() {
        let seen = |entries: &[(u32, u64)]| {
            entries
                .iter()
                .map(|(pane, at)| (("sess".to_owned(), *pane), *at))
                .collect::<BTreeMap<_, _>>()
        };
        let statuses = |mut agents: Vec<Agent>, seen: &BTreeMap<(String, u32), u64>| {
            mark_unread(&mut agents, seen);
            agents.iter().map(|agent| agent.status).collect::<Vec<_>>()
        };

        // Finished at 100: never seen, seen at 150, seen at 50 - before it finished.
        let done = at_pane(Status::Done, 1, "/a");
        assert_eq!(statuses(vec![done.clone()], &seen(&[])), [Status::Unread]);
        assert_eq!(
            statuses(vec![done.clone()], &seen(&[(1, 150)])),
            [Status::Done]
        );
        assert_eq!(
            statuses(vec![done.clone()], &seen(&[(1, 100)])),
            [Status::Done]
        );
        assert_eq!(
            statuses(vec![done.clone()], &seen(&[(1, 50)])),
            [Status::Unread]
        );
        // Another pane's look is not this one's.
        assert_eq!(
            statuses(vec![done.clone()], &seen(&[(2, 150)])),
            [Status::Unread]
        );

        // Only finished work, and only on this machine.
        let running = at_pane(Status::Running, 1, "/a");
        assert_eq!(statuses(vec![running], &seen(&[])), [Status::Running]);
        let remote = Agent {
            host: "dev1".into(),
            ..done
        };
        assert_eq!(statuses(vec![remote], &seen(&[])), [Status::Done]);
    }

    /// Rows must not move under the cursor just because Zellij handed us the
    /// panes in a different order, or because an agent reported.
    #[test]
    fn order_ignores_input_order_and_recency() {
        let rows = |mut agents: Vec<Agent>| {
            sort_for_display(&mut agents, "sess");
            agents.iter().map(|a| a.pane).collect::<Vec<_>>()
        };

        let a = at_pane(Status::Running, 1, "/a");
        let b = at_pane(Status::Running, 2, "/b");
        let c = Agent {
            reported_at: 9_999,
            ..at_pane(Status::Running, 3, "/c")
        };

        assert_eq!(rows(vec![a.clone(), b.clone(), c.clone()]), vec![1, 2, 3]);
        assert_eq!(rows(vec![c.clone(), a.clone(), b.clone()]), vec![1, 2, 3]);
        assert_eq!(rows(vec![b, c, a]), vec![1, 2, 3]);
    }

    /// Reaching an agent in another session costs a detach, so those rows sort
    /// below everything local even when they are the ones shouting.
    #[test]
    fn this_session_sorts_above_other_sessions() {
        let mut elsewhere = agent(Status::NeedsInput, 900, "/remote");
        elsewhere.session = "other".into();
        let mut agents = vec![elsewhere, agent(Status::Idle, 1, "/local")];

        sort_for_display(&mut agents, "sess");
        let labels: Vec<&str> = agents.iter().map(Agent::label).collect();
        assert_eq!(labels, vec!["local", "remote"]);
    }
    #[test]
    fn a_program_report_reads_as_the_most_urgent_of_its_records() {
        assert_eq!(Status::from_program(&["working"]), Some(Status::Running));
        assert_eq!(Status::from_program(&["blocked"]), Some(Status::NeedsInput));
        assert_eq!(Status::from_program(&["error"]), Some(Status::Done));
        assert_eq!(
            Status::from_program(&["idle", "working", "blocked"]),
            Some(Status::NeedsInput),
            "a subtask waiting on you is the agent waiting on you"
        );
        assert_eq!(Status::from_program(&["clear", "?"]), None);
        assert_eq!(Status::from_program(&[]), None);
    }
}
