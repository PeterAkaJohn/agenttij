//! Reconciling reported agents against the panes Zellij actually has.
//!
//! A status board you cannot trust is worse than no board, so nothing reaches
//! the sidebar without a live pane behind it. This is what covers the cases
//! where no hook ever fires: `kill -9`, a closed pane, a dead session, a
//! session from an older Zellij version, or a session that got renamed after
//! the agent read `ZELLIJ_SESSION_NAME`.

use crate::agent::{Agent, Status};
use std::collections::BTreeSet;

/// One terminal pane, flattened out of Zellij's per-session `PaneManifest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneSnapshot {
    pub session: String,
    /// Tab position, which is what `switch_session_with_focus` wants.
    pub tab: usize,
    pub pane: u32,
    /// Pane title. Usually the foreground process, but an agent that sets its
    /// own terminal title will overwrite it — so this is a discovery hint, not
    /// a source of truth.
    pub title: String,
    /// Suppressed panes are running but not on screen. Solo mode parks agents
    /// here instead of leaving them visible.
    pub suppressed: bool,
    /// Floating panes sit on top of the tiled ones. They are somewhere to go
    /// like any other pane, but they are not the workspace slot: that is the
    /// tiled pane the solo swap replaces.
    pub floating: bool,
    /// What the program in it reported about itself through Zellij, and when
    /// (unix seconds). Bound to the pane rather than to a file named after the
    /// session, so it survives a rename and needs no hook.
    pub program: Option<(Status, u64)>,
    /// What Zellij started it running, for a command pane; empty otherwise. A
    /// pane brought back by a resurrection says by it which agent it was, in
    /// which conversation.
    pub command: String,
}

/// The panes alive now, plus the ones the last list had and this one does not.
///
/// A `PaneManifest` drops a pane for a single update while it is being
/// suppressed and has it back in the next one - traced through a burst of
/// `Alt m`, the list went from fifteen panes to thirteen and back to fifteen.
/// Reaping an agent the moment its pane is missing therefore takes a row out of
/// the sidebar for one frame and puts it back: a blink, on someone else's
/// keypress, in a list you are reading. So a pane counts as alive while it is in
/// either list, which costs a closed pane one extra update on screen and is the
/// same grace `Groups::reconcile` gives its members.
pub fn still_alive(now: &[PaneSnapshot], before: &[PaneSnapshot]) -> Vec<PaneSnapshot> {
    let mut alive = now.to_vec();
    alive.extend(
        before
            .iter()
            .filter(|old| {
                !now.iter()
                    .any(|pane| pane.session == old.session && pane.pane == old.pane)
            })
            .cloned(),
    );
    alive
}

/// Whether the panes themselves changed between two lists, leaving aside what
/// their programs reported.
pub fn moved(now: &[PaneSnapshot], before: &[PaneSnapshot]) -> bool {
    let unheard = |panes: &[PaneSnapshot]| -> Vec<PaneSnapshot> {
        panes
            .iter()
            .map(|pane| PaneSnapshot {
                program: None,
                ..pane.clone()
            })
            .collect()
    };
    unheard(now) != unheard(before)
}

/// The terminal pane currently on screen in a tab — the slot a solo swap
/// replaces. `None` when every agent there is parked.
pub fn visible_terminal(panes: &[PaneSnapshot], session: &str, tab: usize) -> Option<u32> {
    panes
        .iter()
        .find(|pane| {
            pane.session == session && pane.tab == tab && !pane.suppressed && !pane.floating
        })
        .map(|pane| pane.pane)
}

/// What is in the slot: the pane we put there ourselves, or failing that
/// whatever the pane list says is on screen.
///
/// A `PaneManifest` is up to a second old, and every key that shows a pane
/// changes the screen *now* — so one keypress later the list still names the
/// pane we just parked. Believing it then is what put two panes on screen: the
/// hide is a no-op because that pane is already parked, and the show
/// un-suppresses its neighbour beside whatever you are actually looking at. What
/// we did ourselves is not a guess, so it wins outright.
///
/// It used to have to be a pane the list already knew, so that a closed one
/// could not haunt the slot. That is the caller's countdown's job, and the
/// filter failed in the one case that matters: a pane opened a keypress ago is
/// alive and *not* in the list, and everything the list does know is parked, so
/// the slot came back empty. `add_to_row` reads an empty slot as "no row to add
/// to" and opens a whole new one, which is how spamming `Alt m` from the sidebar
/// built rows of its own instead of filling the row on screen.
pub fn slot(
    panes: &[PaneSnapshot],
    session: &str,
    tab: usize,
    showing: Option<u32>,
) -> Option<u32> {
    showing.or_else(|| visible_terminal(panes, session, tab))
}

/// Whether a pane list has caught up with the pane we put on screen.
///
/// In our own tab it has to be the only one there: a list taken between the
/// show and the hide has both. One shown in another tab, or floating, replaced
/// nothing in our slot, so being on screen is all there is to wait for.
pub fn confirms(panes: &[PaneSnapshot], session: &str, tab: usize, showing: u32) -> bool {
    let on_screen = || {
        panes
            .iter()
            .filter(|pane| pane.session == session && !pane.suppressed)
    };
    on_screen()
        .find(|pane| pane.pane == showing)
        .is_some_and(|shown| {
            shown.tab != tab
                || shown.floating
                || !on_screen()
                    .any(|other| other.tab == tab && !other.floating && other.pane != showing)
        })
}

/// Whether Zellij brought this session's panes back, rather than opening them
/// new: a pane comes back with the title a sidebar gave it. Only the first list
/// can say, because after it this sidebar names panes too.
pub fn brought_back(panes: &[PaneSnapshot], session: &str) -> bool {
    panes
        .iter()
        .any(|pane| pane.session == session && crate::format::own_title(&pane.title).is_some())
}

/// Drops agents that no longer have anything running behind them.
///
/// Liveness is judged at two different resolutions, because that is all Zellij
/// reliably offers:
///
/// * **Session** — from the live session list, which is derived from IPC
///   sockets and is therefore always accurate.
/// * **Pane** — only for sessions we actually have pane data for. With
///   `session_serialization false` a user's other sessions never publish a
///   pane manifest, and treating "no pane data" as "no panes" would hide every
///   cross-session agent, which is the entire point of the sidebar.
///
/// Empty inputs mean "nothing known yet" rather than "nothing alive", so they
/// drop nothing.
pub fn reconcile(
    agents: Vec<Agent>,
    panes: &[PaneSnapshot],
    live_sessions: &[String],
) -> Vec<Agent> {
    agents
        .into_iter()
        .filter(|agent| {
            // Whether a session on another machine is alive is that machine's
            // business, and its answer arrived with the agent: a host that stops
            // answering stops sending rows at all.
            if !agent.host.is_empty() {
                return true;
            }

            let session_is_dead = !live_sessions.is_empty()
                && !live_sessions.iter().any(|live| live == &agent.session);
            if session_is_dead {
                return false;
            }

            // Only meaningful where we can see the session's panes at all.
            if has_pane_data(panes, &agent.session) {
                return exists(panes, &agent.session, agent.pane);
            }
            true
        })
        .collect()
}

fn has_pane_data(panes: &[PaneSnapshot], session: &str) -> bool {
    panes.iter().any(|pane| pane.session == session)
}

/// Finds agent panes that are not reporting to us, so tools without hooks
/// still show up in the sidebar instead of being silently absent.
///
/// By title, or by what the pane is running (`running`, the panes of this
/// session whose program [`runs_an_agent`]): the sidebar renames the pane on
/// screen to say where it sits in its row, and that name replaces whatever
/// title the agent set - so an agent you were looking at was never found.
pub fn discover(
    panes: &[PaneSnapshot],
    reported: &[Agent],
    names: &[String],
    running: &BTreeSet<(String, u32)>,
) -> Vec<Agent> {
    panes
        .iter()
        .filter(|pane| {
            pane.program.is_some()
                || looks_like_an_agent(&pane.title, names)
                || running.contains(&(pane.session.clone(), pane.pane))
        })
        .filter(|pane| {
            !reported
                .iter()
                .any(|agent| agent.key() == ("", pane.session.as_str(), pane.pane))
        })
        .map(|pane| {
            let (status, reported_at) = pane.program.unwrap_or((Status::Unknown, 0));
            Agent {
                session: pane.session.clone(),
                pane: pane.pane,
                status,
                reported_at,
                title: short_title(&pane.title),
                panes: 1,
                ..Agent::default()
            }
        })
        .collect()
}

/// Takes what a program reported through Zellij over what its hook wrote: the
/// report is on the pane itself and arrives with the pane list, so it is never
/// behind the file. The file still says which project and what changed.
pub fn heard_from_programs(agents: &mut [Agent], panes: &[PaneSnapshot]) {
    for agent in agents.iter_mut().filter(|agent| agent.host.is_empty()) {
        let program = panes
            .iter()
            .find(|pane| pane.session == agent.session && pane.pane == agent.pane)
            .and_then(|pane| pane.program);
        if let Some((status, at)) = program {
            agent.status = status;
            agent.reported_at = at;
        }
    }
}

/// Marks the sidebar's own peek panes. They are panes in the session like any
/// other, so without this they turn up in the list as a row showing the shell
/// command that draws them.
pub const PEEK_MARKER: &str = "agenttij-peek";

/// Lists every remaining pane in a session, so the sidebar can switch to panes
/// that are not agents.
///
/// Solo mode needs this: a pane opened with `n` holds a shell until an agent
/// starts reporting from it, and a pane the sidebar cannot list is a pane you
/// cannot get back to once it is parked.
pub fn list_panes(panes: &[PaneSnapshot], listed: &[Agent], session: &str) -> Vec<Agent> {
    panes
        .iter()
        .filter(|pane| pane.session == session)
        .filter(|pane| !pane.title.contains(PEEK_MARKER))
        .filter(|pane| {
            !listed
                .iter()
                .any(|agent| agent.key() == ("", pane.session.as_str(), pane.pane))
        })
        .map(|pane| Agent {
            session: pane.session.clone(),
            pane: pane.pane,
            status: Status::Pane,
            title: short_title(&pane.title),
            panes: 1,
            ..Agent::default()
        })
        .collect()
}

/// Squeezes a pane title into something that fits a sidebar.
///
/// Titles are often a shell's `user@host:~/path/to/dir`, where the only useful
/// part is the last path segment - except one the sidebar wrote, which already
/// says what the row is called.
pub fn short_title(title: &str) -> String {
    if let Some(name) = crate::format::own_title(title) {
        return name.to_owned();
    }
    let trimmed = title.trim().trim_end_matches('/');
    let tail = trimmed
        .rsplit_once('/')
        .map(|(_, tail)| tail)
        .or_else(|| trimmed.rsplit_once(':').map(|(_, tail)| tail))
        .unwrap_or(trimmed);

    let tail = tail.trim();
    if tail.is_empty() {
        return trimmed.to_string();
    }
    tail.to_string()
}

/// Shells that mean "nothing in particular is running here".
const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "fish", "dash", "nu"];

/// Names a pane by the program running in it — `nvim`, `lazygit` — falling back
/// to the row's own name when that is just a shell.
///
/// A pane sitting at a prompt has no better name than the row it belongs to;
/// saying "zsh" three times over tells you nothing about which is which.
pub fn program_name(command: &[String], fallback: &str) -> String {
    let Some(program) = command.first() else {
        return fallback.to_string();
    };
    let program = program
        .rsplit('/')
        .next()
        .unwrap_or(program)
        .trim()
        .trim_start_matches('-'); // login shells arrive as "-zsh"

    if program.is_empty() || SHELLS.contains(&program) {
        return fallback.to_string();
    }
    program.to_string()
}

/// Tab position of a pane, needed to land on it when switching sessions.
pub fn tab_of(panes: &[PaneSnapshot], session: &str, pane: u32) -> Option<usize> {
    panes
        .iter()
        .find(|candidate| candidate.session == session && candidate.pane == pane)
        .map(|candidate| candidate.tab)
}

fn exists(panes: &[PaneSnapshot], session: &str, pane: u32) -> bool {
    panes
        .iter()
        .any(|candidate| candidate.session == session && candidate.pane == pane)
}

/// Programs that run an agent written in them, which is then the second word.
/// A shell counts when it was handed a script: a wrapper around an agent is
/// how many people start one.
const INTERPRETERS: [&str; 11] = [
    "node", "nodejs", "bun", "deno", "python", "python3", "ruby", "npx", "sh", "bash", "zsh",
];

/// Whether a pane's foreground command is one of the agents: its program, or
/// the script an interpreter was given - `node .../bin/codex.js`. Only those
/// two words, so `nvim codex-notes.md` is an editor.
pub fn runs_an_agent(command: &[String], names: &[String]) -> bool {
    let base = |word: &str| word.rsplit('/').next().unwrap_or(word).to_lowercase();
    let Some(first) = command.first().map(|word| base(word)) else {
        return false;
    };
    let interpreted = INTERPRETERS
        .iter()
        .any(|name| first == *name || first.starts_with(&format!("{name}.")));
    let word = if interpreted {
        command.get(1).map(|word| base(word))
    } else {
        Some(first)
    };
    word.is_some_and(|word| {
        names
            .iter()
            .any(|name| word == *name || word.starts_with(&format!("{name}.")))
    })
}

fn looks_like_an_agent(title: &str, names: &[String]) -> bool {
    let title = title.to_lowercase();
    names.iter().any(|name| title.contains(name.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(session: &str, tab: usize, pane: u32, title: &str) -> PaneSnapshot {
        PaneSnapshot {
            session: session.into(),
            tab,
            pane,
            title: title.into(),
            suppressed: false,
            floating: false,
            program: None,
            command: String::new(),
        }
    }

    fn parked(session: &str, tab: usize, pane: u32, title: &str) -> PaneSnapshot {
        PaneSnapshot {
            suppressed: true,
            ..self::pane(session, tab, pane, title)
        }
    }

    fn floating(session: &str, tab: usize, pane: u32, title: &str) -> PaneSnapshot {
        PaneSnapshot {
            floating: true,
            ..self::pane(session, tab, pane, title)
        }
    }

    /// Zellij's own `Ctrl p e` floats the focused pane, and a session brings
    /// its floating panes back when it is resurrected. It is somewhere to go
    /// like any other pane, but it is not the slot the solo swap replaces -
    /// believing it was meant parking and showing against the wrong pane.
    #[test]
    fn a_floating_pane_does_not_hold_the_workspace_slot() {
        let panes = vec![
            floating("main", 0, 4, "claude, floating"),
            pane("main", 0, 7, "the tiled one"),
        ];
        assert_eq!(visible_terminal(&panes, "main", 0), Some(7));
        assert_eq!(slot(&panes, "main", 0, None), Some(7));

        // And a tab with nothing but a floating pane has no slot at all.
        assert_eq!(visible_terminal(&panes[..1], "main", 0), None);
    }

    /// A pane the list drops for one update is not a pane that has gone.
    #[test]
    fn a_pane_missing_from_one_list_is_still_alive() {
        let before = vec![pane("main", 0, 1, "agent"), pane("main", 0, 2, "editor")];
        let now = vec![pane("main", 0, 1, "agent")];

        let alive = still_alive(&now, &before);
        assert_eq!(alive.len(), 2, "2 is being suppressed, not closing");
        let agents = vec![agent("main", 2)];
        assert_eq!(
            reconcile(agents.clone(), &alive, &["main".into()]).len(),
            1,
            "so its row stays in the list"
        );
        // And the list on its own still reaps it, which is what happens once
        // the second list agrees that it is gone.
        assert!(reconcile(agents, &now, &["main".into()]).is_empty());
    }

    /// The pane list is a second old, so what we last showed beats what it says.
    #[test]
    fn the_slot_believes_what_we_put_there_over_a_stale_list() {
        // Reality: 2 is on screen. The list still says 1 is, from before the
        // cycle that parked it.
        let stale = vec![
            pane("main", 0, 1, "was on screen"),
            parked("main", 0, 2, "is on screen"),
        ];

        assert_eq!(slot(&stale, "main", 0, Some(2)), Some(2));
        // Nothing of our own to go on: the list is all there is.
        assert_eq!(slot(&stale, "main", 0, None), Some(1));
        // A pane opened a keypress ago is in no list yet, and it is still the
        // pane on screen. The caller's countdown is what stops one that never
        // arrives from holding the slot for ever.
        assert_eq!(slot(&stale, "main", 0, Some(99)), Some(99));

        // Every pane the list knows is parked, which is what a burst of shows
        // looks like from behind. An empty slot here reads as "no row on screen"
        // and opens a new one, so this is the case that must not return None.
        let mid_burst = vec![
            parked("main", 0, 1, "parked"),
            parked("main", 0, 2, "parked"),
        ];
        assert_eq!(slot(&mid_burst, "main", 0, Some(3)), Some(3));
        assert_eq!(slot(&mid_burst, "main", 0, None), None);
    }

    fn agent(session: &str, pane: u32) -> Agent {
        Agent {
            session: session.into(),
            pane,
            status: Status::Running,
            reported_at: 10,
            cwd: "/x".into(),
            panes: 1,
            ..Agent::default()
        }
    }

    fn names() -> Vec<String> {
        vec!["claude".to_string(), "codex".to_string()]
    }

    fn live(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn keeps_agents_with_a_live_pane() {
        let panes = vec![pane("main", 0, 3, "zsh")];
        assert_eq!(
            reconcile(vec![agent("main", 3)], &panes, &live(&["main"])),
            vec![agent("main", 3)]
        );
    }

    #[test]
    fn drops_agents_whose_pane_is_gone() {
        let panes = vec![pane("main", 0, 3, "zsh")];
        assert_eq!(
            reconcile(vec![agent("main", 9)], &panes, &live(&["main"])),
            vec![]
        );
    }

    #[test]
    fn drops_agents_whose_session_is_gone() {
        let panes = vec![pane("main", 0, 3, "zsh")];
        assert_eq!(
            reconcile(vec![agent("dead", 3)], &panes, &live(&["main"])),
            vec![]
        );
    }

    /// The `session_serialization false` case: another session is alive but
    /// publishes no pane manifest, so its agents must survive.
    #[test]
    fn keeps_agents_in_a_live_session_we_have_no_pane_data_for() {
        let panes = vec![pane("main", 0, 3, "zsh")];
        let agents = vec![agent("other", 7)];

        assert_eq!(
            reconcile(agents.clone(), &panes, &live(&["main", "other"])),
            agents
        );
    }

    #[test]
    fn no_information_yet_is_not_a_reason_to_drop_anything() {
        let agents = vec![agent("main", 3)];
        assert_eq!(reconcile(agents.clone(), &[], &[]), agents);
    }

    #[test]
    fn a_dead_session_is_dropped_even_without_pane_data() {
        assert_eq!(
            reconcile(vec![agent("dead", 3)], &[], &live(&["main"])),
            vec![]
        );
    }

    #[test]
    fn discovers_unreported_agent_panes_by_title() {
        let panes = vec![pane("main", 1, 4, "codex"), pane("main", 0, 3, "zsh")];
        let found = discover(&panes, &[], &names(), &BTreeSet::new());

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key(), ("", "main", 4));
        assert_eq!(found[0].status, Status::Unknown);
    }

    #[test]
    fn a_program_that_reports_itself_is_an_agent_whatever_it_is_called() {
        let panes = vec![PaneSnapshot {
            program: Some((Status::NeedsInput, 1_700_000_000)),
            ..pane("main", 0, 6, "pi")
        }];
        let found = discover(&panes, &[], &names(), &BTreeSet::new());

        assert_eq!(
            found.len(),
            1,
            "no name in the list, and it said what it was"
        );
        assert_eq!(found[0].status, Status::NeedsInput);
        assert_eq!(found[0].reported_at, 1_700_000_000);
    }

    #[test]
    fn a_report_is_not_a_pane_moving() {
        let before = vec![pane("main", 0, 3, "claude")];
        let heard = vec![PaneSnapshot {
            program: Some((Status::Running, 1)),
            ..pane("main", 0, 3, "claude")
        }];
        assert!(!moved(&heard, &before));
        assert!(moved(&[], &before));
    }

    #[test]
    fn what_a_program_reports_beats_what_its_hook_wrote() {
        let panes = vec![
            PaneSnapshot {
                program: Some((Status::Done, 1_700_000_100)),
                ..pane("main", 0, 3, "claude")
            },
            pane("main", 0, 4, "claude"),
        ];
        let mut agents = vec![
            Agent {
                status: Status::Running,
                root: "/work/api".into(),
                ..agent("main", 3)
            },
            Agent {
                status: Status::Running,
                ..agent("main", 4)
            },
            Agent {
                status: Status::Running,
                host: "box".into(),
                ..agent("main", 3)
            },
        ];
        heard_from_programs(&mut agents, &panes);

        assert_eq!(agents[0].status, Status::Done);
        assert_eq!(agents[0].reported_at, 1_700_000_100);
        assert_eq!(
            agents[0].root, "/work/api",
            "the file still says where it works"
        );
        assert_eq!(
            agents[1].status,
            Status::Running,
            "no report, the hook's word"
        );
        assert_eq!(
            agents[2].status,
            Status::Running,
            "a pane on another machine is not one of these panes"
        );
    }

    #[test]
    fn discovery_never_shadows_a_reporting_agent() {
        let panes = vec![pane("main", 0, 3, "claude")];
        assert_eq!(
            discover(&panes, &[agent("main", 3)], &names(), &BTreeSet::new()),
            vec![]
        );
    }

    #[test]
    fn a_renamed_pane_is_found_by_what_it_runs() {
        let panes = vec![
            pane("main", 0, 4, "· api 1/3"),
            pane("main", 0, 5, "· api 2/3"),
        ];
        let running = BTreeSet::from([("main".to_owned(), 4)]);
        let found = discover(&panes, &[], &names(), &running);
        assert_eq!(found.iter().map(|a| a.pane).collect::<Vec<_>>(), vec![4]);
    }

    #[test]
    fn an_agent_is_its_program_or_the_script_an_interpreter_runs() {
        let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let agents = crate::config::DEFAULT_AGENTS.map(str::to_owned);
        let agent = |line: &str| runs_an_agent(&words(line), &agents);
        assert!(agent("codex"));
        assert!(agent(
            "/usr/bin/node /usr/lib/node_modules/@openai/codex/bin/codex.js"
        ));
        assert!(agent("python3.12 /home/pp/.local/bin/aider --model x"));
        assert!(
            !agent("nvim codex-notes.md"),
            "an editor on a file named after one"
        );
        assert!(!agent("node server.js"));
        assert!(!runs_an_agent(&[], &names()));
    }

    #[test]
    fn the_visible_slot_skips_parked_panes() {
        let panes = vec![
            parked("main", 0, 3, "claude"),
            pane("main", 0, 4, "claude"),
            pane("main", 1, 5, "claude"),
        ];

        assert_eq!(visible_terminal(&panes, "main", 0), Some(4));
        assert_eq!(visible_terminal(&panes, "main", 1), Some(5));
        assert_eq!(visible_terminal(&panes, "other", 0), None);
    }

    /// A pane is shown before the one it replaces is hidden, so a list taken
    /// in between has both on screen. Taking that list as caught up handed the
    /// slot back to it, which names the pane on its way out: the next `Alt V`
    /// walked from there, parked what was already parked, and split the screen.
    #[test]
    fn a_list_caught_between_show_and_hide_has_not_caught_up() {
        let between = vec![
            pane("main", 0, 3, "leaving"),
            pane("main", 0, 4, "shown"),
            parked("main", 0, 5, "parked"),
        ];
        assert!(!confirms(&between, "main", 0, 4));

        let after = vec![
            parked("main", 0, 3, "leaving"),
            pane("main", 0, 4, "shown"),
            parked("main", 0, 5, "parked"),
        ];
        assert!(confirms(&after, "main", 0, 4));
        // Another tab's panes, and a floating one, are not in the slot's way.
        let elsewhere = [
            after.clone(),
            vec![pane("main", 1, 6, "tab"), floating("main", 0, 7, "f")],
        ]
        .concat();
        assert!(confirms(&elsewhere, "main", 0, 4));
        assert!(!confirms(&after, "main", 0, 3));
        // One shown in another tab, beside whatever that tab has, and one that
        // floats: neither took our slot, and waiting for them to be alone kept
        // the slot naming a pane of another tab, which the next show then hid.
        let far = [elsewhere, vec![pane("main", 1, 8, "beside")]].concat();
        assert!(confirms(&far, "main", 0, 6));
        assert!(confirms(&far, "main", 0, 7));
    }

    #[test]
    fn a_session_brought_back_has_a_title_a_sidebar_wrote() {
        let new = vec![pane("main", 0, 0, "claude"), pane("other", 0, 0, "· api")];
        assert!(!brought_back(&new, "main"));
        let back = vec![pane("main", 0, 0, "· offichaos 1/3")];
        assert!(brought_back(&back, "main"));
    }

    #[test]
    fn every_pane_parked_leaves_no_slot() {
        let panes = vec![
            parked("main", 0, 3, "claude"),
            parked("main", 0, 4, "claude"),
        ];
        assert_eq!(visible_terminal(&panes, "main", 0), None);
    }

    #[test]
    fn lists_panes_that_are_not_agents() {
        let panes = vec![
            pane("main", 0, 3, "pp@host:~/personal/agenttij"),
            pane("main", 0, 4, "claude"),
            pane("other", 0, 9, "zsh"),
        ];
        let listed = discover(&panes, &[], &names(), &BTreeSet::new());

        let extra = list_panes(&panes, &listed, "main");
        assert_eq!(extra.len(), 1, "only the non-agent pane in this session");
        assert_eq!(extra[0].key(), ("", "main", 3));
        assert_eq!(extra[0].status, Status::Pane);
        assert_eq!(extra[0].label(), "agenttij");
    }

    /// A peek is the sidebar's own doing, and showing the command that draws it
    /// as a switchable row is nonsense.
    #[test]
    fn our_own_peek_panes_are_not_listed() {
        let panes = vec![
            pane("main", 0, 3, "zsh"),
            pane(
                "main",
                0,
                9,
                "sh -c while :; do clear; zellij … agenttij-peek main 3",
            ),
        ];

        let listed = list_panes(&panes, &[], "main");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].key(), ("", "main", 3));
    }

    #[test]
    fn listing_panes_never_duplicates_a_row() {
        let panes = vec![pane("main", 0, 3, "zsh")];
        let listed = list_panes(&panes, &[], "main");
        assert_eq!(list_panes(&panes, &listed, "main"), vec![]);
    }

    #[test]
    fn a_pane_is_named_after_what_runs_in_it() {
        let command = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();

        assert_eq!(program_name(&command(&["nvim", "."]), "api"), "nvim");
        assert_eq!(
            program_name(&command(&["/usr/bin/lazygit"]), "api"),
            "lazygit"
        );
        // A shell is not a program worth naming a row after.
        assert_eq!(program_name(&command(&["zsh"]), "api"), "api");
        assert_eq!(program_name(&command(&["-zsh"]), "api"), "api");
        assert_eq!(program_name(&command(&["/bin/bash"]), "api"), "api");
        assert_eq!(program_name(&[], "api"), "api");
    }

    #[test]
    fn titles_shrink_to_something_readable() {
        assert_eq!(short_title("pp@host:~/personal/agenttij"), "agenttij");
        assert_eq!(short_title("~/personal/agenttij/"), "agenttij");
        assert_eq!(short_title("nvim ."), "nvim .");
        assert_eq!(short_title("zsh"), "zsh");
        assert_eq!(short_title("· agenttij 1/3"), "agenttij", "not `3`");
        assert_eq!(short_title(""), "");
    }

    #[test]
    fn finds_the_tab_to_land_on() {
        let panes = vec![pane("main", 0, 3, "zsh"), pane("main", 2, 7, "claude")];

        assert_eq!(tab_of(&panes, "main", 7), Some(2));
        assert_eq!(tab_of(&panes, "main", 99), None);
    }
}
