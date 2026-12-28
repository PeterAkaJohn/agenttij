//! Plugin lifecycle: events in, sidebar out.

use std::collections::{BTreeMap, BTreeSet};

use agenttij_core::{
    agent,
    api::{self, Call, Request},
    config::Scope,
    format, order, panes, project, reading, scan, Agent, Config, Group, Groups, Kind, PaneSnapshot,
    Status,
};
use zellij_tile::prelude::*;

use crate::{
    actions,
    jump::{Act, Jump},
    render, snapshot,
};

/// End of text: the byte a terminal sends for Ctrl-C, and the only thing this
/// plugin ever writes into a pane.
const INTERRUPT: u8 = 0x03;

/// How many ticks between asking a host what it has. Slower than the local scan
/// because every one is an ssh, and much slower after one fails: a machine that
/// is asleep should cost a connection attempt a minute, not one a second.
const HOST_TICKS: u8 = 5;
const HOST_BACKOFF: u8 = 60;

/// How many ticks between session lists when nothing says the sessions changed.
/// Asking dials every live session's socket (`assert_socket`, zellij-utils), and
/// cost 0.9ms of CPU a second at one every five ticks with a single session up.
/// So it is asked when the sessions `SessionUpdate` names change, or when a scan
/// that changed names a session not known to be alive - and this rarely for the
/// rest: with `session_serialization false` Zellij reports no other session.
const SESSION_TICKS: u8 = 30;

/// How often the state files are re-read. A `sh` fork at this rate is noise;
/// see `agenttij_core::scan` for why we shell out at all.
const TICK_SECONDS: f64 = 1.0;

/// How many scans in a row that read the same bytes skip the rebuild.
/// Rebuilding and redrawing on every scan was most of what an idle sidebar cost
/// the server (1.7ms of 6 a second, measured with five groups of three), and the
/// same files change nothing it shows but the ages. Whatever else changes an
/// input of the rebuild without rebuilding clears `last_scan`; this is the
/// backstop for anything that does not.
const REBUILD_TICKS: u8 = 5;

/// The projects a snapshot's rows were in, once each, in the order it had them.
fn projects_of(snapshot: &order::Snapshot) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for row in &snapshot.rows {
        let project = project::display(&row.cwd).to_owned();
        if !seen.contains(&project) {
            seen.push(project);
        }
    }
    seen
}

/// The host's clock, through WASI: no fork, and the clock the hook writes with.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// How long a picked directory stays worth acting on. Long enough for the scan
/// that carries it (a second), short enough that a request nobody answered —
/// no sidebar in that session, or one that was not running yet — cannot open a
/// row much later.
const OPENING_SECONDS: u64 = 15;

/// How many snapshots to keep for one session: this boot's live record and the
/// last few restarts' worth. Each session keeps its own, so this is a depth
/// rather than a total.
const SNAPSHOTS: usize = 4;

#[derive(Default, PartialEq, Eq)]
enum Permissions {
    #[default]
    Pending,
    Granted,
    Denied,
}

/// What the sidebar's one input line is for at the moment.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Field {
    /// Naming the project with this key — and joining it to any other project of
    /// that name.
    Project(String),
    /// The machines to watch, as a comma-separated list, so adding and removing
    /// one are the same edit.
    Hosts,
    /// A new name for this session, prefilled with the one it has.
    Session,
    /// An answer for the agent in this pane of this session, which is waiting
    /// on you.
    Reply(String, u32),
}

/// Something that cannot be undone, waiting for the second press that does it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Close,
    Interrupt,
}

/// What the cursor is on. A project is addressed by its root rather than by a
/// pane, because it is not one — it stands for every row that shares that root.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Selection {
    Row { session: String, pane: u32 },
    Project(String),
}

impl Selection {
    fn of(agent: &Agent) -> Self {
        match agent.kind {
            Kind::Project { .. } => Self::Project(project::root(agent).to_owned()),
            _ => Self::Row {
                session: agent.session.clone(),
                pane: agent.pane,
            },
        }
    }
}

#[derive(Default)]
pub struct Sidebar {
    config: Config,
    /// Agents from the last scan of the state files.
    reported: Vec<Agent>,
    /// What the sidebar shows: reported plus discovered, reconciled and sorted.
    agents: Vec<Agent>,
    /// Panes from `SessionUpdate`. Covers this session always, and other
    /// sessions only when they publish a manifest (see `panes::reconcile`).
    panes: Vec<PaneSnapshot>,
    /// Live sessions from the last scan — the reliable liveness signal.
    live_sessions: Vec<String>,
    /// The row we were on before this one, for flipping back to it.
    previous_row: Option<u32>,
    /// Local panes that are sitting inside a session on another machine, and
    /// which one. Adding a pane while looking at one of these puts it *there*:
    /// the row you can see belongs to that machine, so the pane should too.
    attached: BTreeMap<u32, (String, String)>,
    /// The session someone jumped away from, so `B` can go back to it. Shared
    /// through a file, because the sidebar there is a different instance in a
    /// different process.
    previous_session: Option<String>,
    /// What a second press would do, and to what. Closing a pane and
    /// interrupting an agent are the two things here that cannot be undone, so
    /// both take two presses and say what they are about to take.
    pending: Option<(Pending, Selection)>,
    /// Show only what needs you, across every project and session.
    only_blocked: bool,
    /// Rows showing their panes underneath them, by machine and primary. The
    /// host is empty for this one — a pane id only means something with the
    /// machine it is on beside it.
    expanded: BTreeSet<(String, u32)>,
    /// How you left the sidebar: the order you put things in, and what you
    /// folded away. Written when it changes and read back when one starts.
    arrangement: order::Arrangement,
    /// Whether the remembered arrangement has been asked for yet.
    order_read: bool,
    /// Whether it has arrived. Nothing is written back before it has, or a
    /// sidebar that started a second ago would save its blank slate over it.
    order_loaded: bool,
    /// Whether the grouping it remembers has been put back — once per run, since
    /// after that the live grouping is the truth.
    groups_restored: bool,
    /// Whether Zellij brought this session's panes back (`panes::brought_back`),
    /// from the first pane list that had any.
    brought_back: Option<bool>,
    /// Rows of a remembered workspace still to be opened, one per tick.
    restoring: Vec<order::Workspace>,
    /// Rows Zellij brought back that a remembered row is owed to: the pane, and
    /// the panes that row had behind it.
    ///
    /// A resurrected pane is a stranger - its id is new and the grouping was
    /// written in the ids of the run before - so a session that comes back with
    /// several panes comes back with none of them tied together. Each stands in
    /// for one remembered row, and gets that row's companions opened behind it.
    filling: Vec<(u32, order::Workspace)>,
    /// What the input line is collecting, and what has been typed so far.
    typing: Option<(Field, String)>,
    /// Which git roots each project holds, from before folding hid any of them —
    /// naming a project has to reach every root inside it, or the halves of a
    /// merged one would come apart the moment you renamed it.
    project_roots: BTreeMap<String, BTreeSet<String>>,
    /// The rows each project holds in this session, kept from before folding
    /// dropped them — a folded project still has to be openable and closable.
    projects: BTreeMap<String, Vec<u32>>,
    /// The position label each pane currently carries, so a pane is only renamed
    /// when what it should say has actually changed.
    positions: BTreeMap<u32, String>,
    /// Cached answers to "where is this pane" and "what is running in it".
    ///
    /// Both are host round-trips, and asking per row on every rebuild made the
    /// sidebar lag under the burst of updates that arrives exactly when you are
    /// moving around in it. Asked once per pane; after that Zellij says when
    /// either changes (`CommandChanged`, `CwdChanged`), so a `cd` still shows up.
    cwds: BTreeMap<u32, String>,
    programs: BTreeMap<u32, String>,
    /// What brings each agent's conversation back, by pane, for the snapshot:
    /// a row rebuilt after a reboot runs that rather than its template.
    resumes: BTreeMap<u32, String>,
    /// What each pane of this session runs in the foreground, the same way:
    /// how an agent with no hook is found once its title has been replaced.
    running: BTreeMap<u32, Vec<String>>,
    /// What each unhooked agent's screen said last, by pane, and which panes
    /// those are; read one at a time, every other tick (`read_unhooked`).
    readings: BTreeMap<u32, reading::Reading>,
    unhooked: Vec<u32>,
    read_turn: u64,
    /// What project a pane's directory belongs to, and the directory it was
    /// asked about — so a `cd` re-asks and nothing else does. Only panes nothing
    /// reports on need this; an agent's hook has already answered it.
    roots: BTreeMap<u32, (String, String)>,
    /// Ticks until the session list is re-read.
    sessions_in: u8,
    /// The sessions agents report from that were not alive when last asked.
    strangers: BTreeSet<String>,
    /// The machines whose answer is still on its way.
    asked: BTreeSet<String>,
    /// Scans to let pass before the shared arrangement is taken from one again:
    /// those that may have read the file before our own save landed.
    saving: u8,
    /// The sessions the last `SessionUpdate` named, to ask again when they move.
    session_names: Vec<String>,
    /// The tab we live in, from the manifest rather than a host call.
    tab: Option<usize>,
    /// The pane we last put on screen, and how many pane lists may still
    /// disagree before we stop insisting.
    ///
    /// Every key that shows a pane changes the screen immediately, while the
    /// pane list saying so is up to a second behind — and acting on the old one
    /// hides a pane that is already parked (nothing happens) and un-suppresses
    /// its neighbour next to what you are looking at. That is the second column.
    /// The countdown is the same idea as `Groups::unseen`: believe ourselves for
    /// a few updates, then let the list win, so a show that never landed cannot
    /// wedge the slot for ever.
    showing: Option<(u32, u8)>,
    /// The row an add opened a pane for and never learned the id of, with the
    /// same kind of countdown.
    ///
    /// Zellij answers with no pane id when the action outruns its one-second
    /// completion timeout, and opens the pane regardless - which under a burst
    /// of `Alt m` left panes in no row at all. The next pane list names the
    /// pane; this names the row it belongs to.
    orphan: Option<(u32, u8)>,
    /// The request already answered: when it was asked and what it asked for.
    ///
    /// The `rm` that takes a request off the pile is a fork, and a scan that
    /// read the file before it lands carries the request again - so one `Enter`
    /// on a workspace of three rows restored it three times, nine panes in nine
    /// rows. Measured in the wild, three copies of each of three directories.
    answered: Option<(u64, String)>,
    /// The stamp of the snapshot this sidebar is keeping up to date, so it
    /// replaces its own record and nobody else's.
    ///
    /// Keying that on the boot was not enough: a session killed and resurrected
    /// in the same boot comes back holding one row - Zellij does not serialize a
    /// parked pane - and its new sidebar replaced the entry describing all the
    /// rows it was there to bring back. Measured: two rows of three before the
    /// kill, one row and no workspace left after it. A run that has not written
    /// one yet writes a *new* entry, so the last run's survives to be restored.
    snapshot_at: Option<u64>,
    /// The pane list before this one, so a pane the manifest drops for a single
    /// update is not read as a pane that closed. See `panes::still_alive`.
    previous_panes: Vec<PaneSnapshot>,
    /// What a popup is placed against (`actions::popup`), from the last pane
    /// list.
    popup_frame: Option<actions::Frame>,
    /// Lines of the pane this instance is peeking at, when it is a peek.
    peeked: Vec<String>,
    /// The size Zellij mirrors the peeked pane into, once asked; and whether the
    /// mirror closed on us, which leaves reading the pane once a second.
    mirrored: Option<(usize, usize)>,
    mirror_closed: bool,
    /// The palette, when this instance is one.
    palette: Jump,
    /// What Zellij remembers about resurrectable sessions, when this instance is
    /// the palette: whether a sidebar was in one, and what it was working on.
    past: Vec<scan::Past>,
    /// Which boot and which Zellij server this is: the boot tells a snapshot of
    /// this session's rows apart from the live record of them, and the server
    /// says whether the pane ids written down are ours. Empty until the answer
    /// lands.
    run: order::Run,
    /// Whether that answer has landed - it may be empty, where there is no
    /// boot id to read, and that is an answer too.
    boot_known: bool,
    /// Directories from zoxide, best first, when this instance is the picker,
    /// and the home directory they are shortened against.
    frecent: Vec<String>,
    home: String,
    /// How many times the list has been asked for, so a machine that answers
    /// with nothing is asked a few times and then left alone.
    dirs_asked: u8,
    /// What this controller last told the world about its rows, so it only says
    /// so again when the answer changed.
    published: (Vec<scan::Row>, Vec<scan::Member>),
    /// Rows and their panes as a machine elsewhere published them, by host.
    remote_rows: BTreeMap<String, (Vec<scan::Row>, Vec<scan::Member>)>,
    /// Sessions Zellij can bring back, for the palette to offer.
    dead_sessions: Vec<(String, u64)>,
    /// What each watched machine last told us, and when to ask it again.
    remote: BTreeMap<String, Vec<Agent>>,
    hosts_in: BTreeMap<String, u8>,
    /// The palette has jumped and is waiting to disappear. Closing a focused
    /// floating pane hands focus back to whatever had it before, which undoes
    /// the jump — so the close waits for the tick after it.
    leaving: bool,
    /// Our own plugin url, for launching a peek instance of ourselves.
    own_url: Option<String>,
    /// Whether the pane has been named yet.
    named: bool,
    /// Whether the row this session started with has been filled out from the
    /// layout's `group` template.
    filled: bool,
    /// Whether the folder-naming has had its one go.
    folder_named: bool,
    /// Our own pane id. Read once: `get_plugin_ids` is a host round-trip, and it
    /// answers the same thing every time.
    plugin_id: u32,
    /// Which panes belong to which row. Only meaningful in solo mode, where a
    /// row is a place to work rather than a single pane.
    groups: Groups,
    current_session: String,
    /// Host clock from the last scan.
    now: u64,
    /// What the last scan read, while nothing else has changed what a rebuild
    /// would make of it: anything that does without rebuilding clears it.
    last_scan: Option<Vec<u8>>,
    /// Scans in a row that matched it and skipped the rebuild.
    unchanged: u8,
    /// When each row was last on screen with someone looking, by session and
    /// primary pane: what tells finished work you have read from work you have
    /// not. Every sidebar's looks, from the files the scan reads.
    seen: BTreeMap<(String, u32), u64>,
    /// Whether anyone is looking at this tab: a client attached, with this tab
    /// open. A row on screen in a session nobody is attached to is not read.
    watched: bool,
    /// Something to say in the notice line, and for how many more ticks: what
    /// went wrong with something asked for, which would otherwise fail silently.
    said: Option<(String, u8)>,
    /// Whether our own pane floats - a sidebar summoned with `Alt a` - rather
    /// than sitting in the layout.
    floating: bool,
    /// Whether the layout was asked back after our pane was folded into a
    /// one-line stack, so it is asked once per fold rather than on every update.
    unfolding: bool,
    /// The swap layout our tab is on, which says whether `z` folds or unfolds.
    swap_layout: Option<String>,
    /// How far the keybind list is scrolled.
    help_offset: usize,
    /// How many are watching this session on the web, while it is shared.
    shared: Option<usize>,
    banner: String,
    /// The highlighted agent, tracked by pane rather than by index so the
    /// cursor sticks to an agent while the list re-sorts underneath it.
    selected: Option<Selection>,
    permissions: Permissions,
    /// Requests from the agent API waiting on a claim, or on git for a
    /// worktree, by id.
    calls: BTreeMap<String, Call>,
    /// This session's rows and the project each is in, before folding hides
    /// some of them: what `agenttij list` reports.
    rows_here: Vec<(String, Agent)>,
    /// Panes agents opened through the API: the only ones an agent may close.
    /// Not written down, so a reload forgets them and they become the user's.
    opened_by_agents: BTreeSet<u32>,
}

impl ZellijPlugin for Sidebar {
    fn load(&mut self, configuration: BTreeMap<String, String>) {
        self.config = Config::from_map(&configuration);
        self.plugin_id = get_plugin_ids().plugin_id;

        request_permission(&[
            PermissionType::ReadApplicationState, // session and pane metadata
            PermissionType::ChangeApplicationState, // focus a pane, switch session
            PermissionType::RunCommands,          // read state files, open a preview
            PermissionType::OpenTerminalsOrPlugins, // start an agent pane with `n`
            PermissionType::WriteToStdin,         // the interrupt byte, a reply, a peek
            PermissionType::ReadPaneContents,     // a peek, mirrored live
        ]);
        subscribe(&[
            EventType::Timer,
            EventType::SessionUpdate,
            EventType::RunCommandResult,
            EventType::Key,
            EventType::PermissionRequestResult,
            EventType::CommandChanged,
            EventType::CwdChanged,
        ]);
        // A peek hidden with the floating layer (`Alt f`, a click on a tiled
        // pane) used to live on unseen, re-reading its pane every second. Since
        // 0.45 Zellij tells a floating plugin when its layer hides.
        if self.config.peek.is_some() || self.config.help {
            subscribe(&[EventType::Visible]);
        }
        if self.config.peek.is_some() {
            subscribe(&[EventType::LiveViewStateChanged]);
        }

        // The sidebar is a pane you navigate to like any other — and so is the
        // palette, which has to hold focus to be typed into at all. Unselectable
        // meant focus bounced straight back to the sidebar, whose next keystroke
        // closes whatever floating instance it opened.
        // A bar is a status line and a controller is not on screen at all;
        // neither should ever take focus.
        set_selectable(!self.config.bar && !self.config.remote);
        // The keybind list never changes, so it has nothing to wake up for.
        if !self.config.help {
            set_timeout(TICK_SECONDS);
        }

        if self.config.dirs {
            self.palette.verb("open a group here");
            self.palette.takes_a_path();
        }
    }

    fn update(&mut self, event: Event) -> bool {
        match event {
            Event::Timer(_) => {
                // A notice that has run out has to leave the screen even when
                // no scan changes anything.
                let said = self.said.is_some();
                self.tick();
                said && self.said.is_none()
            }
            Event::Visible(false) if self.config.peek.is_some() || self.config.help => {
                close_self();
                false
            }
            Event::LiveViewStateChanged {
                state: MirrorState::Closed(_),
                ..
            } => {
                self.mirror_closed = true;
                self.mirrored = None;
                true
            }
            Event::RunCommandResult(exit, stdout, stderr, context) => {
                let asked = context.get(scan::CONTEXT_KEY).map(String::as_str);
                let call = context.get(api::CONTEXT_ID).cloned();
                if asked == Some(scan::CONTEXT_WORKTREE)
                    || asked == Some(scan::CONTEXT_WORKTREE_GONE)
                {
                    return self.worktree_answered(
                        asked == Some(scan::CONTEXT_WORKTREE),
                        exit,
                        &stdout,
                        &stderr,
                        call,
                    );
                }
                if asked == Some(api::CONTEXT_CLAIM) {
                    if let Some(call) = call.and_then(|id| self.calls.remove(&id)) {
                        if exit == Some(0) {
                            return self.act_on(call);
                        }
                    }
                    return false;
                }
                if asked == Some(api::CONTEXT_ANSWER) {
                    return false;
                }
                if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_HOST) {
                    let host = context.get(scan::CONTEXT_PANE).cloned().unwrap_or_default();
                    return self.absorb_host(&host, exit, &stdout);
                }
                self.absorb_scan(&stdout, &context)
            }
            // Zellij reads every pane that printed something once a second,
            // parked ones included, and says when what it runs or where it works
            // changed. The tick used to ask the same of one pane per second.
            Event::CommandChanged(PaneId::Terminal(pane), command, _, _) => {
                self.heard_command(pane, command);
                false
            }
            Event::CwdChanged(PaneId::Terminal(pane), cwd, _) => {
                let now = cwd.to_string_lossy().into_owned();
                if let Some(known) = self.cwds.get_mut(&pane).filter(|known| **known != now) {
                    *known = now;
                    self.last_scan = None;
                }
                false
            }
            Event::SessionUpdate(sessions, _) => {
                // Zellij 0.45 sent this every second whether or not anything
                // moved; 0.46 sends it when something changed, which includes a
                // title or the focus. An identical pane list means there is
                // nothing new to draw. The scan tick keeps ages fresh.
                let names: Vec<String> = sessions
                    .iter()
                    .map(|session| session.name.clone())
                    .collect();
                if names != self.session_names {
                    self.session_names = names;
                    self.sessions_in = 0;
                }
                let panes = snapshot::panes(&sessions);
                // A program reporting a new status is news, but no pane moved:
                // what counts updates for a pane to appear or come back must not
                // spend one on it.
                let moved = panes::moved(&panes, &self.panes);
                let heard = panes != self.panes;
                // Before the early return below: attaching moves no pane.
                let watched = snapshot::watched(&sessions, self.plugin_id);
                // Someone looking marks the group on screen read, on a rebuild.
                if watched != self.watched {
                    self.last_scan = None;
                }
                self.watched = watched;
                self.floating = snapshot::floating(&sessions, self.plugin_id);
                self.popup_frame = snapshot::popup_frame(&sessions, self.plugin_id);
                self.unfold(&sessions);
                self.swap_layout = snapshot::swap_layout(&sessions, self.plugin_id);
                let shared = snapshot::shared(&sessions);
                let sharing_moved = shared != self.shared;
                self.shared = shared;
                self.banner = match shared {
                    Some(0) => "shared on the web".to_owned(),
                    Some(watching) => format!("on the web · {watching} watching"),
                    None => String::new(),
                };
                if moved {
                    self.previous_panes = std::mem::replace(&mut self.panes, panes);
                    if let Some(name) = snapshot::current_session(&sessions) {
                        self.current_session = name;
                    }
                } else if heard {
                    self.panes = panes;
                }

                // Only here: reconciling against a stale pane list would drop a
                // companion added since the last update, which is exactly how
                // the grouping used to fall apart the moment it was made.
                let here: Vec<u32> = self
                    .panes
                    .iter()
                    .filter(|pane| pane.session == self.current_session)
                    .map(|pane| pane.pane)
                    .collect();
                if !here.is_empty() && self.brought_back.is_none() {
                    self.brought_back =
                        Some(panes::brought_back(&self.panes, &self.current_session));
                }
                // Before reconciling, which is what turns an unknown pane into
                // a row of its own: a pane we opened and lost the id of is in
                // this list and in no row, and it belongs to the row it was
                // opened for.
                // The record lasts its full countdown rather than ending at
                // the first pane it takes in: two adds can lose their panes in
                // one burst and the panes turn up in different lists, and
                // clearing on the first left the second a row of its own.
                if let Some((beside, lives)) = self.orphan.filter(|_| moved) {
                    self.groups.adopt(&here, beside);
                    self.orphan = lives.checked_sub(1).map(|left| (beside, left));
                }
                // On every update, moved or not. A member's grace is counted in
                // updates, and an identical list is still an update that did not
                // name it - so a pane that never arrived at all used to sit in
                // its row for ever once the session went quiet, and cycling onto
                // it parked what was on screen and showed nothing.
                let regrouped = self.groups.reconcile(&here);
                if !heard && !regrouped && !sharing_moved && self.tab.is_some() && self.named {
                    return false;
                }
                // A list that agrees with us has caught up and can be trusted
                // again; one that does not spends a life. Only a list that moved
                // counts: an identical one is not news, and reaching here with
                // one only means reconcile gave up on something.
                // A pane the list knew and no longer has is closed, not slow:
                // `panes::slot` believes `showing` over the list now, so without
                // this a pane closed with Zellij's own key would hold the slot
                // for the whole countdown and the next `Alt m` would park a pane
                // that is not there. Closed once its row has given up on it,
                // which takes a few updates: the list drops a pane for one as it
                // is suppressed, and taking that for a close lost the slot and
                // sent the cursor to the first row.
                let closed = self.showing.is_some_and(|(pane, _)| {
                    let listed = |panes: &[PaneSnapshot]| {
                        panes
                            .iter()
                            .any(|one| one.session == self.current_session && one.pane == pane)
                    };
                    listed(&self.previous_panes)
                        && !listed(&self.panes)
                        && self.groups.group_of(pane).is_none()
                });
                if closed {
                    self.showing = None;
                }
                if moved {
                    self.showing = match self.showing {
                        Some((pane, lives)) => {
                            let agrees = self.tab.is_some_and(|tab| {
                                panes::confirms(&self.panes, &self.current_session, tab, pane)
                            });
                            match agrees {
                                true => None,
                                false => lives.checked_sub(1).map(|left| (pane, left)),
                            }
                        }
                        None => None,
                    };
                }
                self.restore_groups(&here);
                self.fill_first_row(&here);
                self.tab = snapshot::own_tab(&sessions, self.plugin_id).or(self.tab);
                if self.own_url.is_none() {
                    self.own_url = snapshot::own_url(&sessions, self.plugin_id);
                }
                self.name_self();
                self.rebuild();
                true
            }
            Event::Key(key) => self.on_key(key),
            Event::PermissionRequestResult(status) => {
                self.permissions = match status {
                    PermissionStatus::Granted => Permissions::Granted,
                    PermissionStatus::Denied => Permissions::Denied,
                };
                // Not in `load`: a command run before the grant lands is dropped
                // and nothing says so — measured, the picker asked twice there
                // and zoxide was never started. This is the first moment a
                // command of ours can run.
                if self.permissions == Permissions::Granted
                    && self.config.help
                    && !self.config.popup
                {
                    actions::size_help(self.plugin_id);
                }
                if self.permissions == Permissions::Granted {
                    // At once rather than on the first tick: nothing about the
                    // arrangement is saved until it has been read, so a row made
                    // in a sidebar's first second was not written down.
                    if !self.config.help {
                        self.read_order();
                    }
                    if self.config.dirs {
                        self.ask_for_dirs();
                    }
                    if self.config.jump {
                        self.ask_for_past();
                    }
                    let command = scan::boot_command();
                    let words: Vec<&str> = command.iter().map(String::as_str).collect();
                    run_command(
                        &words,
                        BTreeMap::from([(
                            scan::CONTEXT_KEY.to_owned(),
                            scan::CONTEXT_BOOT.to_owned(),
                        )]),
                    );
                }

                self.name_self();
                true
            }
            _ => false,
        }
    }

    /// Messages from a keybind, via `MessagePlugin`. This is how cycling works
    /// while the *agent* has focus, which is the point of it — you are typing to
    /// an agent and want the editor beside it, without going through the sidebar
    /// first.
    fn pipe(&mut self, message: PipeMessage) -> bool {
        if let Some(call) = Request::from_pipe(&message.name, &message.args) {
            self.claim(call);
            return false;
        }
        // No `unblock_cli_pipe_input` here: it needs `ReadCliPipes`, which this
        // plugin does not ask for, and Zellij releases a CLI pipe by itself once
        // every plugin that heard it has returned (`PendingPipes`, `pipes.rs`).
        // The call sat here refused, logged on every pipe, while what really
        // kept a remote `zellij pipe` waiting was its stdin (`</dev/null`).
        if let PipeSource::Cli(_) = &message.source {
            // A pipe from the command line names no plugin, so every instance
            // of this one in the session hears it - a sidebar summoned with
            // `Alt a`, a palette, a peek - and each used to act on it: a remote
            // add opened two panes. Only the one keeping the rows answers: the
            // sidebar in the layout, or a controller. A keybind's message is
            // addressed by configuration and reaches one instance anyway.
            let keeps_rows = self.config.remote || (self.manages_rows() && !self.floating);
            if !keeps_rows {
                return false;
            }
        }
        // Whatever it did changed which pane is on screen or which row holds it,
        // and the sidebar draws both. Waiting for the next pane update to say so
        // leaves the mark a beat behind the screen.
        let handled = matches!(
            message.name.as_str(),
            "cycle"
                | "cycle-back"
                | "flip"
                | "pane"
                | "back"
                | "new"
                | "add"
                | "show"
                | "close"
                | "worktree"
        );
        match message.name.as_str() {
            "cycle" => self.cycle(),
            "cycle-back" => self.cycle_back(),

            "flip" => self.flip_pane(),
            // Which pane, as the number on its frame. A payload rather than a
            // configuration key: `payload` is a message field, so nine bindings
            // stay one plugin instead of nine.
            "pane" => {
                if let Some(index) = message
                    .payload
                    .as_ref()
                    .and_then(|raw| raw.trim().parse().ok())
                {
                    self.show_index(index);
                }
            }
            "back" => self.go_back(),
            "new" => self.new_row(),
            "add" => self.add_to_row(),
            // The row on screen, since whoever pressed it is looking at that.
            "worktree" => {
                let on_screen = self.row_in(self.slot());
                let row = self
                    .rows_here
                    .iter()
                    .find(|(_, row)| Some(row.pane) == on_screen)
                    .cloned();
                if let Some((_, row)) = row {
                    self.worktree(&row);
                }
            }
            // A controller is told which pane to show, since the sidebar asking
            // is looking at a list of them.
            "show" => {
                if let Some(pane) = message
                    .payload
                    .as_deref()
                    .and_then(|p| p.trim().parse().ok())
                {
                    self.show_pane(pane);
                }
            }
            "close" => {
                if let Some(pane) = message
                    .payload
                    .as_deref()
                    .and_then(|p| p.trim().parse().ok())
                {
                    let closing = self.groups.closing(pane, true);
                    for pane in closing {
                        close_pane_with_id(PaneId::Terminal(pane));
                    }
                }
            }
            _ => {}
        }
        handled
    }

    fn render(&mut self, rows: usize, cols: usize) {
        let inset = 2 * usize::from(self.config.popup);
        let (inner_rows, inner_cols) = (rows.saturating_sub(inset), cols.saturating_sub(inset));
        // Before anything is drawn: a host call made after a print is read
        // together with it and fails to parse, which left a framed peek empty.
        let mirrored = self.config.peek.is_some() && self.mirror(inner_rows, inner_cols);
        if self.config.popup {
            render::frame(&self.config.title, rows, cols);
        }
        let (rows, cols) = (inner_rows, inner_cols);
        if self.config.help {
            // Scrolls when it still does not fit; says so only then.
            let lines = agenttij_core::help::lines(cols);
            let room = lines.len().saturating_sub(rows.saturating_sub(1));
            self.help_offset = self.help_offset.min(room);
            let hint = if room > 0 {
                "j/k scroll · any other key closes"
            } else {
                "any key closes"
            };
            render::draw_lines(&lines, self.help_offset, rows, cols, hint);
            return;
        }
        if self.config.peek.is_some() {
            match mirrored {
                true => render::line_at("any key closes", rows.saturating_sub(1), cols),
                false => render::draw_peek(&self.peeked, rows, cols),
            }
            return;
        }
        if self.config.jump {
            self.palette.draw(rows, cols, &self.config.colors);
            return;
        }
        if self.config.bar {
            render::draw_bar(&self.agents, self.now, cols, &self.config.colors);
            return;
        }
        // A controller draws nothing. It is not on the screen to draw on.
        if self.config.remote {
            return;
        }

        let prompt = self.prompt();
        let on_screen = self.slot();
        let on_screen_row =
            on_screen.and_then(|pane| self.groups.group_of(pane).map(Group::primary));
        render::draw(&render::View {
            on_screen,
            on_screen_row,
            rows,
            cols,
            prompt: prompt.as_deref(),
            agents: &self.agents,
            cursor: self.cursor(),
            now: self.now,
            notice: self.notice(),
            banner: Some(self.banner.as_str()).filter(|banner| !banner.is_empty()),
            current_session: &self.current_session,
            colors: &self.config.colors,
        });
    }
}

impl Sidebar {
    /// Re-arms the timer first, so a failed scan never stops the clock.
    fn tick(&mut self) {
        // The jump has landed by now, so this pane can go without taking the
        // focus with it.
        if self.leaving {
            close_self();
            return;
        }
        set_timeout(TICK_SECONDS);
        self.said = self
            .said
            .take()
            .and_then(|(text, left)| left.checked_sub(1).map(|left| (text, left)));

        // Once the session list has arrived, so a folder whose name is already
        // taken gets a number rather than a silent failure.
        self.name_after_folder();

        // A workspace being rebuilt, a row at a time.
        self.restore_next_row();

        // Whatever the permission event did or did not do: while the picker has
        // no list, keep asking. Bounded, so a machine with no zoxide is asked
        // three times and then left alone.
        if self.config.dirs && self.home.is_empty() {
            self.ask_for_dirs();
        }

        // Not while the grant is pending either: a command issued then is
        // dropped without a word, and the arrangement is read once - a first
        // tick ahead of the grant left a sidebar that never loaded or saved its
        // projects, hosts or rows for as long as it ran.
        if self.permissions != Permissions::Granted || self.config.help {
            return;
        }

        // The backstop for reading the arrangement, should the grant's own
        // moment have passed without it.
        self.read_order();
        self.read_unhooked();

        if let Some((session, pane)) = self.config.peek.clone() {
            // Mirrored, the pane needs no reading; what is left is saying it
            // was looked at, which the read did on the way.
            let command = match self.mirrored.is_some() {
                true => scan::seen_command(&session, pane, unix_now()).to_vec(),
                false => scan::dump_command(&self.config.peek_host, &session, pane),
            };
            if !self.asked.insert(String::new()) {
                return;
            }
            let words: Vec<&str> = command.iter().map(String::as_str).collect();
            let context =
                BTreeMap::from([(scan::CONTEXT_KEY.to_owned(), scan::CONTEXT_PEEK.to_owned())]);
            run_command(&words, context);
            return;
        }

        // Which sessions are alive, from the host rather than from a forked
        // `zellij list-sessions`. It has to come from here and not `SessionUpdate`:
        // that only learns of other sessions through files a session with
        // `session_serialization false` never writes, while this walks the socket
        // directory, which is true the moment a session starts.
        if self.sessions_in == 0 {
            self.sessions_in = SESSION_TICKS;
            if let Ok(sessions) = get_session_list() {
                let live: Vec<String> = sessions
                    .live_sessions
                    .iter()
                    .map(|session| session.name.clone())
                    .collect();
                if live != self.live_sessions {
                    self.last_scan = None;
                }
                self.live_sessions = live;
                // Only the palette offers these, and only it pays for keeping
                // them: a dead session is not something to watch.
                if self.config.jump {
                    // The duration is how long ago it was last alive; without it
                    // a list of dead animals says nothing about which is which.
                    self.dead_sessions = sessions
                        .resurrectable_sessions
                        .iter()
                        .map(|(name, since)| (name.clone(), since.as_secs()))
                        .collect();
                }
            }
        }
        self.sessions_in = self.sessions_in.saturating_sub(1);

        for host in self.hosts() {
            let due = self.hosts_in.entry(host.clone()).or_default();
            if *due > 0 {
                *due -= 1;
                continue;
            }
            // One question at a time: over a connection that died in a suspend
            // none is answered for minutes, and each was an ssh more.
            if !self.asked.insert(host.clone()) {
                continue;
            }
            *due = HOST_TICKS;

            let command = scan::host_command(&host);
            let words: Vec<&str> = command.iter().map(String::as_str).collect();
            run_command(
                &words,
                BTreeMap::from([
                    (scan::CONTEXT_KEY.to_owned(), scan::CONTEXT_HOST.to_owned()),
                    (scan::CONTEXT_PANE.to_owned(), host),
                ]),
            );
        }

        let context =
            BTreeMap::from([(scan::CONTEXT_KEY.to_owned(), scan::CONTEXT_SCAN.to_owned())]);
        run_command(&scan::command(), context);
    }

    /// What a machine answered, or that it did not.
    ///
    /// A host that fails is asked again much later rather than dropped: a laptop
    /// closing its lid should not delete the agents it had, it should stop
    /// mentioning them — which is what happens, since its rows go with its answer.
    fn absorb_host(&mut self, host: &str, exit: Option<i32>, stdout: &[u8]) -> bool {
        self.asked.remove(host);
        // Dropped while its answer was on the way.
        if !self.hosts().iter().any(|watched| watched == host) {
            return false;
        }
        if exit != Some(0) {
            self.remote.remove(host);
            self.remote_rows.remove(host);
            self.hosts_in.insert(host.to_owned(), HOST_BACKOFF);
            self.rebuild();
            return true;
        }

        let text = String::from_utf8_lossy(stdout);
        let scanned = scan::parse(&format!("0\n{text}").into_bytes());
        let (mut agents, rows, members) = scanned
            .map(|scan| (scan.agents, scan.rows, scan.members))
            .unwrap_or_default();
        // The host is set as it is read: the file on that machine has no idea it
        // is being looked at from here.
        for agent in &mut agents {
            agent.host = host.to_owned();
        }
        self.remote.insert(host.to_owned(), agents);
        self.remote_rows.insert(host.to_owned(), (rows, members));
        self.rebuild();
        true
    }

    fn absorb_scan(&mut self, stdout: &[u8], context: &BTreeMap<String, String>) -> bool {
        if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_ORDER) {
            self.arrangement = order::decode(&String::from_utf8_lossy(stdout));
            // Nothing is written back before this point: an arrangement saved
            // from the default one would take the file's projects, names and
            // rows with it.
            self.order_loaded = true;
            self.answer_to_old_names();
            self.settle_rows();
            self.rebuild();
            return true;
        }
        if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_PAST) {
            self.past = scan::parse_past(&String::from_utf8_lossy(stdout));
            self.refresh_palette();
            return true;
        }
        if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_READ) {
            let pane = context
                .get(scan::CONTEXT_PANE)
                .and_then(|pane| pane.parse::<u32>().ok());
            let screen = String::from_utf8_lossy(stdout);
            // Nothing came back when the pane is gone; that is not a screen.
            if let (Some(pane), false) = (pane, screen.trim().is_empty()) {
                let before = self.readings.get(&pane).map(|read| read.status);
                let read = reading::read(self.readings.get(&pane), &screen, self.now);
                let now = read.status;
                self.readings.insert(pane, read);
                self.rebuild();
                // Told the same way a hook's report is: once, as it happens.
                let row = self
                    .agents
                    .iter()
                    .find(|agent| self.is_here(agent) && agent.pane == pane)
                    .cloned();
                match (before, now, row) {
                    (Some(was), Status::NeedsInput, Some(row)) if was != Status::NeedsInput => {
                        actions::notify(&self.config.notify, &row, "needs input")
                    }
                    (Some(Status::Running | Status::NeedsInput), Status::Done, Some(row)) => {
                        self.notify_finished(&row)
                    }
                    _ => {}
                }
            }
            return true;
        }
        if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_BOOT) {
            self.run = order::Run::read(&String::from_utf8_lossy(stdout));
            self.boot_known = true;
            self.settle_rows();
            self.rebuild();
            return true;
        }
        if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_DIRS) {
            let (home, frecent) = scan::parse_dirs(&String::from_utf8_lossy(stdout));
            self.home = home;
            self.frecent = frecent;
            self.refresh_palette();
            return true;
        }
        if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_PROJECT) {
            let project = String::from_utf8_lossy(stdout).trim().to_owned();
            let pane = context
                .get(scan::CONTEXT_PANE)
                .and_then(|pane| pane.parse::<u32>().ok());
            if let (Some(pane), false) = (pane, project.is_empty()) {
                if let Some((_, known)) = self.roots.get_mut(&pane) {
                    *known = project;
                }
            }
            self.rebuild();
            return true;
        }
        if context.get(scan::CONTEXT_KEY).map(String::as_str) == Some(scan::CONTEXT_PEEK) {
            self.asked.clear();
            self.peeked = String::from_utf8_lossy(stdout)
                .lines()
                .map(str::to_owned)
                .collect();
            return true;
        }
        if context.get(scan::CONTEXT_KEY).map(String::as_str) != Some(scan::CONTEXT_SCAN) {
            return false;
        }
        // The clock goes in front, where `date` used to put it.
        let mut stamped = format!("{}\n", unix_now()).into_bytes();
        stamped.extend_from_slice(stdout);
        let Some(mut result) = scan::parse(&stamped) else {
            return false;
        };
        for agent in &mut result.agents {
            agent.session = self.known_as(std::mem::take(&mut agent.session));
        }

        let was = std::mem::replace(&mut self.now, result.now);
        let same = self.last_scan.as_deref() == Some(stdout);
        if !same {
            self.last_scan = Some(stdout.to_vec());
            // Once per stranger. A session that ended leaves its agents' files,
            // and one renamed still reports under the old name: asking for the
            // list on every scan that changed dialled every session each time.
            let strangers: BTreeSet<String> = result
                .agents
                .iter()
                .filter(|agent| !self.live_sessions.contains(&agent.session))
                .map(|agent| agent.session.clone())
                .collect();
            if !strangers.is_subset(&self.strangers) {
                self.sessions_in = 0;
            }
            self.strangers = strangers;
        }
        // What another session's sidebar did to the arrangement they share.
        // Not from a scan that may be older than what was just saved here.
        if self.saving > 0 {
            self.saving -= 1;
            if self.saving == 0 {
                self.last_scan = None;
            }
        } else if !same && self.order_loaded {
            self.arrangement
                .share(order::decode(&String::from_utf8_lossy(stdout)));
        }
        let answered = self.answered.clone();
        self.previous_session = result.from.filter(|from| *from != self.current_session);
        // The later of the two: a look written a moment ago can be missing from
        // a scan that started before it landed, and must not come back unread.
        // Kept only for rows something still reports on, so it stays small.
        let mut seen: BTreeMap<(String, u32), u64> = BTreeMap::new();
        for ((session, pane), at) in result.seen {
            let known = seen.entry((self.known_as(session), pane)).or_default();
            *known = (*known).max(at);
        }
        for (row, at) in std::mem::take(&mut self.seen) {
            let reported = result
                .agents
                .iter()
                .any(|agent| agent.key() == ("", row.0.as_str(), row.1));
            if reported {
                let known = seen.entry(row).or_default();
                *known = (*known).max(at);
            }
        }
        self.seen = seen;

        let before = std::mem::replace(&mut self.reported, result.agents);
        if self.config.jump {
            self.refresh_palette();
            return true;
        }

        // A picker somewhere asked for a row. Only this session's sidebar can
        // answer — the file is machine-wide — and only while the ask is fresh, so
        // one that nobody was there to hear cannot open a row tomorrow morning.
        if let Some(asked) = result.restoring.filter(|asked| {
            asked.session == self.current_session
                && self.config.solo
                && !self.config.bar
                && !self.config.remote
                && result.now.saturating_sub(asked.asked_at) <= OPENING_SECONDS
                && !self.answered(asked.asked_at, &asked.path)
        }) {
            self.answered = Some((asked.asked_at, asked.path.clone()));
            actions::clear_row_request();
            self.restore_workspace(&asked.path);
        }

        if let Some(opening) = result.opening.filter(|opening| {
            opening.session == self.current_session
                && self.config.solo
                && !self.config.bar
                && !self.config.remote
                && result.now.saturating_sub(opening.asked_at) <= OPENING_SECONDS
                && !self.answered(opening.asked_at, &opening.path)
        }) {
            self.answered = Some((opening.asked_at, opening.path.clone()));
            actions::clear_row_request();
            self.start_row(Some(&opening.path));
        }
        let rebuilt = !same || self.answered != answered || self.unchanged >= REBUILD_TICKS;
        if rebuilt {
            self.unchanged = 0;
            self.rebuild();
        } else {
            self.unchanged += 1;
        }

        // Only agents that *became* blocked, so a waiting agent is announced
        // once rather than every second.
        for agent in agent::newly_blocked(&before, &self.reported) {
            actions::notify(&self.config.notify, agent, "needs input");
        }
        let finished: Vec<Agent> = agent::newly_finished(&before, &self.reported)
            .into_iter()
            .cloned()
            .collect();
        for agent in &finished {
            self.notify_finished(agent);
        }
        rebuilt
            || self.agents.iter().any(|agent| {
                format::age(was, agent.reported_at) != format::age(self.now, agent.reported_at)
            })
    }

    /// An agent that was running before this session was renamed still writes
    /// its state under the name it was born with. As the scan is read, not as
    /// the list is built: whatever compares the two found no such agent, and one
    /// in a renamed session was never said to have finished.
    fn known_as(&self, session: String) -> String {
        match self.arrangement.aliases.get(&self.current_session) {
            Some(names) if names.contains(&session) => self.current_session.clone(),
            _ => session,
        }
    }

    /// The same for what is already read, when the names are learned.
    fn answer_to_old_names(&mut self) {
        let mut reported = std::mem::take(&mut self.reported);
        for agent in &mut reported {
            agent.session = self.known_as(std::mem::take(&mut agent.session));
        }
        self.reported = reported;
        self.last_scan = None;
    }

    /// Rebuilds the visible list from the last scan and the current panes.
    ///
    /// Idempotent, and safe to call from either input: reconciliation drops
    /// agents whose pane is gone, discovery adds agent panes that are not
    /// reporting, and the sort puts whatever needs attention on top.
    fn rebuild(&mut self) {
        let mut reported = self.reported.clone();
        for agents in self.remote.values() {
            reported.extend(agents.iter().cloned());
        }
        // A machine can have rows with no agent in them — a shell someone left
        // open is still somewhere to go. The controller there published them, so
        // they are rows here too, the same as a plain pane is one locally.
        for (host, (rows, _)) in &self.remote_rows {
            for row in rows {
                let known = reported
                    .iter()
                    .any(|agent| agent.session == row.session && agent.pane == row.primary);
                if known {
                    continue;
                }
                reported.push(Agent {
                    session: row.session.clone(),
                    pane: row.primary,
                    status: Status::Pane,
                    host: host.clone(),
                    title: row.name.clone(),
                    // What that machine calls it is also what to file it under,
                    // or every row from a session with no agents lands in the
                    // project that has no name.
                    root: row.name.clone(),
                    panes: row.panes,
                    ..Agent::default()
                });
            }
        }
        // Against both lists: a pane the manifest drops for one update while it
        // is being suppressed would otherwise take its row out of the sidebar
        // and put it back a second later, which reads as a blink in a list you
        // are trying to read.
        let alive = panes::still_alive(&self.panes, &self.previous_panes);
        let mut agents = panes::reconcile(reported, &alive, &self.live_sessions);
        panes::heard_from_programs(&mut agents, &self.panes);
        self.resumes = agents
            .iter()
            .filter(|agent| agent.session == self.current_session && agent.host.is_empty())
            .filter(|agent| !agent.resume.is_empty())
            .map(|agent| (agent.pane, agent.resume.clone()))
            .collect();
        let running = self.running_agents();
        let mut discovered = panes::discover(&self.panes, &agents, &self.config.agents, &running);
        // What their screens said, for the ones in this session that do not
        // say for themselves.
        let reporting: BTreeSet<u32> = self
            .panes
            .iter()
            .filter(|pane| pane.session == self.current_session && pane.program.is_some())
            .map(|pane| pane.pane)
            .collect();
        self.unhooked = discovered
            .iter()
            .filter(|agent| agent.session == self.current_session)
            .map(|agent| agent.pane)
            .filter(|pane| !reporting.contains(pane))
            .collect();
        let unhooked = &self.unhooked;
        self.readings.retain(|pane, _| unhooked.contains(pane));
        for agent in discovered
            .iter_mut()
            .filter(|agent| agent.session == self.current_session)
        {
            if let Some(read) = self
                .readings
                .get(&agent.pane)
                .filter(|read| read.status != Status::Unknown)
            {
                agent.status = read.status;
                agent.reported_at = read.since;
            }
        }
        agents.extend(discovered);

        // In solo mode a row is a group of panes, so the rows are the groups:
        // one per agent, with its companions folded inside rather than listed.
        if self.config.solo {
            agents = self.group_rows(agents);
        }
        agent::mark_unread(&mut agents, &self.seen);
        self.read_what_is_watched(&mut agents);

        // A row on another machine knows how many panes it has, because the
        // controller there said so. Without this it draws as a lone pane.
        for agent in agents.iter_mut().filter(|agent| !agent.host.is_empty()) {
            if let Some(row) = self.remote_row(&agent.host, &agent.session, agent.pane) {
                agent.panes = row.panes;
            }
        }

        if self.config.scope == Scope::Session {
            // A machine you asked to watch is not "another session": `scope`
            // decides how far to look on *this* box, and you already said how
            // far to look beyond it by naming the host.
            agents.retain(|agent| !agent.host.is_empty() || agent.session == self.current_session);
        }
        agent::sort_for_display(&mut agents, &self.current_session);
        let mut agents = self.arranged(agents);
        // Before `!` and folding hide any: what is hidden still has a frame to
        // title, a worktree to let go of, and an agent asking after it.
        self.rows_here = agents
            .iter()
            .filter(|row| self.is_here(row))
            .map(|row| {
                let key = project::key(row, &self.arrangement.names).to_owned();
                (key, row.clone())
            })
            .collect();
        // Only what needs you: rows, not the panes underneath them — a pane is
        // never the thing that is blocked.
        if self.only_blocked {
            agents.retain(|agent| agent.status == Status::NeedsInput);
        }
        if self.config.solo {
            agents = self.with_expanded_panes(agents);
        }

        // Before folding, which drops rows the sidebar still has to be able to
        // act on.
        self.projects.clear();
        self.project_roots.clear();
        for row in agents.iter().filter(|row| row.kind == Kind::Row) {
            let key = project::key(row, &self.arrangement.names).to_owned();
            self.project_roots
                .entry(key.clone())
                .or_default()
                .insert(project::root(row).to_owned());
            // Only this session's rows can be shown, closed or interrupted -
            // and a session on another machine may well have the same name.
            if row.session == self.current_session && row.host.is_empty() {
                self.projects.entry(key).or_default().push(row.pane);
            }
        }
        // A bar has no rows to gather, and a header carries the worst status of
        // the rows under it — counting one would count that agent twice.
        let agents = if self.config.bar {
            agents
        } else {
            project::group(agents, &self.arrangement.folded, &self.arrangement.names)
        };

        self.agents = agents;
        self.publish_rows();
        self.resync_selection();
        self.label_positions();
        // Last, from what this rebuild learned. Written only when a pane moved,
        // and before the rows it moved had a directory, it left a session with
        // two groups and nothing to restore them from, for as long as nothing
        // else moved - hours, and then the machine restarted.
        self.remember_groups();
    }

    /// Whether this instance is the sidebar that owns the rows. A palette, a
    /// peek, the keybind list and a bar run the same update path with a grouping
    /// of their own - every pane a row of one - and acting on it does damage:
    /// the palette, launched with `solo`, renamed the pane on screen from
    /// `· api 1/3` to `· api`, and the sidebar's cache kept it that way.
    fn manages_rows(&self) -> bool {
        !(self.config.jump || self.config.bar || self.config.help || self.config.peek.is_some())
    }

    /// Marks the rows on screen as read, if someone is looking at them.
    ///
    /// On every rebuild rather than when a row is shown: a row that finishes
    /// while you watch it was read as it finished, and should never show as
    /// unread at all. Only the sidebar owning the rows writes, and only rows of
    /// its own session - a look elsewhere is that session's sidebar's business.
    fn read_what_is_watched(&mut self, agents: &mut [Agent]) {
        if !self.watched || !self.manages_rows() {
            return;
        }
        let on_screen: BTreeSet<u32> = self
            .panes
            .iter()
            .filter(|pane| {
                pane.session == self.current_session
                    && Some(pane.tab) == self.tab
                    && !pane.suppressed
                    && !pane.floating
            })
            .map(|pane| self.row_in(Some(pane.pane)).unwrap_or(pane.pane))
            .collect();
        for agent in agents.iter_mut().filter(|agent| {
            agent.status == Status::Unread
                && agent.host.is_empty()
                && agent.session == self.current_session
                && on_screen.contains(&agent.pane)
        }) {
            agent.status = Status::Done;
            self.seen
                .insert((agent.session.clone(), agent.pane), self.now);
            let command = scan::seen_command(&agent.session, agent.pane, self.now);
            let words: Vec<&str> = command.iter().map(String::as_str).collect();
            run_command(&words, BTreeMap::new());
        }
    }

    /// Keeps the cursor on a real row after the list changes underneath it.
    fn resync_selection(&mut self) {
        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|selection| self.find(selection).is_some());

        // A pane opened a moment ago is not a row yet — it becomes one when the
        // manifest catches up — so a selection pointing at a live pane is
        // waiting, not stale, and moving the cursor off it would undo the
        // following that put it there. One the list has yet to name, or has
        // dropped for an update, is still in its row or on screen.
        let arriving = matches!(
            self.selected.as_ref(),
            Some(Selection::Row { session, pane })
                if self.panes.iter().any(|snapshot| {
                    snapshot.session == *session && snapshot.pane == *pane
                }) || (*session == self.current_session
                    && (self.groups.group_of(*pane).is_some()
                        || self.showing.is_some_and(|(shown, _)| shown == *pane)))
        );

        if !still_there && !arriving {
            self.selected = self.agents.first().map(Selection::of);
        }
    }

    fn on_key(&mut self, key: KeyWithModifier) -> bool {
        // Leave modified keys to Zellij, so the sidebar never eats a binding —
        // except Shift, which is not a binding, it is a capital letter. Some
        // terminals report it as one and some report the modifier separately, so
        // both arrive here as the capital.
        let shift = key.key_modifiers.len() == 1 && key.key_modifiers.contains(&KeyModifier::Shift);
        if !key.key_modifiers.is_empty() && !shift {
            // A popup takes every key, bindings included, so one ignored here
            // would do nothing at all: it closes the popup instead.
            if self.config.popup {
                close_self();
            }
            return false;
        }
        let bare_key = match key.bare_key {
            BareKey::Char(letter) if shift => BareKey::Char(letter.to_ascii_uppercase()),
            other => other,
        };

        // The palette reads everything: a q is a letter here.
        if self.config.jump {
            return match self.palette.key(bare_key) {
                Act::Stay => true,
                Act::Close => {
                    close_self();
                    false
                }
                Act::Go(agenttij_core::jump::Target::Workspace { session, stamp }) => {
                    // Which one, not just whose: a session keeps a snapshot per
                    // run and they are not equally good.
                    let workspace = format!("{session}@{stamp}");
                    actions::ask_for_workspace(&self.current_session, unix_now(), &workspace);
                    self.leaving = true;
                    set_timeout(0.1);
                    false
                }
                Act::Go(agenttij_core::jump::Target::Dir { path }) => {
                    // `~` is the shell's, not the kernel's: nothing downstream
                    // would understand it, and the picker is the only place that
                    // knows what it stands for.
                    let path = match path.strip_prefix('~') {
                        Some(rest) => format!("{}{rest}", self.home),
                        None => path,
                    };
                    actions::ask_for_row(&self.current_session, unix_now(), &path);
                    self.leaving = true;
                    set_timeout(0.1);
                    false
                }
                Act::Go(target) => {
                    let slot = self.slot();
                    actions::go_to_target(&target, &self.current_session, slot, self.config.solo);
                    self.leaving = true;
                    set_timeout(0.1);
                    false
                }
            };
        }

        // The keybind list scrolls where it does not fit, and closes on
        // anything else.
        if self.config.help {
            match bare_key {
                BareKey::Char('j') | BareKey::Down => {
                    self.help_offset += 1;
                    return true;
                }
                BareKey::Char('k') | BareKey::Up => {
                    self.help_offset = self.help_offset.saturating_sub(1);
                    return true;
                }
                _ => {}
            }
        }
        // A peek is a still picture of someone else's pane: there is nothing to
        // type into it, so any key dismisses it.
        if self.config.peek.is_some() || self.config.help {
            close_self();
            return false;
        }

        // Naming a project takes every key until it is done, so a name can
        // contain a q, a d, or anything else that means something out here.
        if let Some((field, typed)) = self.typing.take() {
            return self.type_into(field, typed, bare_key);
        }

        // Any key at all disarms a pending delete, including the one that then
        // does something else entirely.
        let armed = self.pending.take();

        match bare_key {
            // Straight to a pane of the row on screen by the number its frame
            // shows. Digits are free: Zellij only binds them inside its own tab
            // mode, where the sidebar never has the keyboard.
            BareKey::Char(digit) if digit.is_ascii_digit() && digit != '0' => {
                self.show_index(digit as usize - '0' as usize);
                true
            }
            BareKey::Char('\'') => {
                self.flip_pane();
                true
            }
            BareKey::Down | BareKey::Char('j') => self.move_cursor(1),
            BareKey::Up | BareKey::Char('k') => self.move_cursor(-1),
            BareKey::Enter => {
                let Some(agent) = self.selected_agent().cloned() else {
                    return false;
                };
                // A folded project has nothing to go to until it is open, so
                // Enter opens it; an open one goes to the first row inside.
                if let Kind::Project { folded } = agent.kind {
                    let project = project::key(&agent, &self.arrangement.names).to_owned();
                    if folded {
                        self.arrangement.folded.remove(&project);
                        self.save_order();
                        self.rebuild();
                        return true;
                    }
                    if let Some(row) = self.rows_of(&project).first().copied() {
                        self.switch_to_row(row);
                    }
                    return false;
                }

                // One pane of a row on another machine: that machine shows it,
                // and if we are already attached the change is simply there.
                if !agent.host.is_empty() && matches!(agent.kind, Kind::Pane { .. }) {
                    actions::ask(&agent.host, &agent.session, "show", Some(agent.pane));
                    return false;
                }

                // A session belongs to the machine running it, so there is
                // nothing to switch to: open a pane that is attached to it.
                if !agent.host.is_empty() {
                    let visible = self.slot();
                    let opened =
                        actions::attach(&agent.host, &agent.session, visible, self.config.solo);
                    // Joins the row you were on, like `a` does: it took that
                    // row's place on screen, so `v` gets you back.
                    if let Some(PaneId::Terminal(opened)) = opened {
                        self.took_slot(opened);
                        if let Some(visible) = visible {
                            self.groups.add(visible, opened);
                        }
                        self.attached
                            .insert(opened, (agent.host.clone(), agent.session.clone()));
                    }
                    return false;
                }

                let here = agent.session == self.current_session;
                if self.config.solo && here && matches!(agent.kind, Kind::Pane { .. }) {
                    self.show_pane(agent.pane);
                } else if self.config.solo && here {
                    self.switch_to_row(agent.pane);
                } else {
                    if agent.session != self.current_session {
                        actions::remember(&self.current_session);
                    }
                    actions::go_to(&agent, &self.current_session, &self.panes);
                }
                true
            }
            // Everywhere you could go, filtered by typing.
            BareKey::Char('/') => {
                if let (Some(url), Some(frame)) = (self.own_url.clone(), self.popup_frame) {
                    actions::jump(&url, self.config.solo, frame);
                }
                false
            }
            // Every key and what it does, for when you have forgotten.
            BareKey::Char('?') => {
                if let (Some(url), Some(frame)) = (self.own_url.clone(), self.popup_frame) {
                    actions::help(&url, frame);
                }
                false
            }
            // Show or hide a row's other panes, so you can go straight to one.
            BareKey::Tab => {
                if let Some(agent) = self.selected_agent().cloned() {
                    if let Kind::Project { folded } = agent.kind {
                        let project = project::key(&agent, &self.arrangement.names).to_owned();
                        if folded {
                            self.arrangement.folded.remove(&project);
                        } else {
                            self.arrangement.folded.insert(project);
                        }
                        self.save_order();
                        self.rebuild();
                        return true;
                    }
                    let row = if matches!(agent.kind, Kind::Pane { .. }) {
                        self.groups
                            .group_of(agent.pane)
                            .map(|group| group.primary())
                    } else {
                        Some(agent.pane)
                    };
                    let host = agent.host.clone();
                    let opens = match row {
                        Some(row) if host.is_empty() => self.groups.members_of(row).len() > 1,
                        Some(row) => self.remote_members(&host, &agent.session, row).len() > 1,
                        None => false,
                    };
                    if let Some(row) = row.filter(|_| opens) {
                        if !self.expanded.remove(&(host.clone(), row)) {
                            self.expanded.insert((host, row));
                        }
                        self.rebuild();
                    }
                }
                true
            }
            // Move what the cursor is on, rather than the cursor: J and K put the
            // list in the order you want it in.
            BareKey::Char('J') => self.shift_selection(true),
            BareKey::Char('K') => self.shift_selection(false),
            // Name a project — and name two of them the same to make them one.
            BareKey::Char('r') => {
                let Some(agent) = self.selected_agent() else {
                    return false;
                };
                if matches!(agent.kind, Kind::Project { .. }) {
                    let project = project::key(agent, &self.arrangement.names).to_owned();
                    self.typing = Some((Field::Project(project), String::new()));
                }
                true
            }
            // The machines to watch. Prefilled with the ones already watched,
            // because removing one is the same edit as adding one.
            BareKey::Char('h') => {
                let watched = self
                    .arrangement
                    .hosts
                    .get(&self.current_session)
                    .cloned()
                    .unwrap_or_default();
                self.typing = Some((Field::Hosts, watched.join(",")));
                true
            }
            // Project to project, wrapping, so a long list is a couple of keys
            // rather than a scroll.
            BareKey::Char(']') => self.jump_project(1),
            BareKey::Char('[') => self.jump_project(-1),
            // Fold to the rail or back, by the swap layout's name: one press
            // either way, where Zellij's `Alt ]` cycles and its first press on a
            // session's starting layout lands on `sidebar`, changing nothing.
            BareKey::Char('z') if !self.floating && !self.config.bar => {
                let rail = self.swap_layout.as_deref() == Some("rail");
                apply_tiled_swap_layout(if rail { "sidebar" } else { "rail" });
                false
            }
            // Cycle to the next pane in the row on screen. The same thing is a
            // keybind away when the agent itself has focus, which is the point.
            BareKey::Char('v') => {
                // A row on another machine is cycled by the machine it is on;
                // there is nothing here to cycle.
                match self.selected_agent().cloned() {
                    Some(agent) if !agent.host.is_empty() => {
                        actions::ask(&agent.host, &agent.session, "cycle", None);
                    }
                    _ => self.cycle(),
                }
                // The mark that says which row is on screen has just moved, and
                // waiting for the next pane update to say so is a visible beat
                // of the sidebar disagreeing with the screen.
                true
            }
            // Put a pane back where it belongs: whatever the cursor is on joins
            // the row on screen. A pane opened with Zellij's own key, or by a
            // message that reached another sidebar, is a row of its own and there
            // was no way to fix that short of closing it.
            BareKey::Char('m') => {
                self.join_to_row();
                true
            }
            // Rename this session. Prefilled, because a rename is usually an edit
            // of what is there rather than a fresh answer.
            BareKey::Char('S') => {
                self.typing = Some((Field::Session, self.current_session.clone()));
                true
            }
            // An answer for an agent waiting on you, typed here and sent with
            // Enter - only when the layout asked for it, and only to a row on
            // this machine that is waiting, in this session or another.
            BareKey::Char('R') => {
                let waiting = self.selected_agent().filter(|agent| {
                    self.config.reply
                        && agent.kind == Kind::Row
                        && agent.status == Status::NeedsInput
                        && agent.host.is_empty()
                });
                if let Some(agent) = waiting {
                    let field = Field::Reply(agent.session.clone(), agent.pane);
                    self.typing = Some((field, String::new()));
                }
                true
            }
            // A row somewhere else entirely: pick the directory first, and the
            // row is built there with everything the template asks for.
            BareKey::Char('G') => {
                if let (Some(url), Some(frame)) = (self.own_url.clone(), self.popup_frame) {
                    actions::pick_dir(&url, frame);
                }
                false
            }
            // Backwards. Nothing remote: the controller over there cycles one
            // way, and asking it to go back would need a second verb for a row
            // whose panes you cannot see anyway.
            BareKey::Char('V') => {
                self.cycle_back();
                true
            }
            // Add a pane to the selected row: an editor beside the agent, a log,
            // whatever. It joins the group instead of becoming a row of its own.
            BareKey::Char('a') => {
                match self.selected_agent().cloned() {
                    // The same ask as `Alt m` from an attached pane, fallback and
                    // all: a bare ask did nothing on a machine with no agenttij
                    // to answer it, and said nothing either.
                    Some(agent) if !agent.host.is_empty() => {
                        let cwd = self.remote_cwd(&agent.host, &agent.session);
                        actions::add_remote_pane(&agent.host, &agent.session, cwd.as_deref());
                    }
                    _ => self.add_to_row(),
                }
                true
            }
            // A new agent pane that takes over the slot, parking the current
            // one rather than splitting the screen with it.
            BareKey::Char('n') => {
                self.new_row();
                true
            }
            // Back to the row we came from.
            BareKey::Char('b') => {
                self.go_back();
                true
            }
            // Back to the session we came from — the other direction of the same
            // idea, and the way out of a session you jumped into.
            BareKey::Char('B') => {
                if let Some(session) = self.previous_session.clone() {
                    actions::leave_for(&session, &self.current_session);
                }
                false
            }
            // A new row on that code in a worktree of its own, for a second agent
            // that must not share the first one's files.
            // Share this session on the web - from a phone, say - with
            // Zellij's own screen for it.
            BareKey::Char('s') => {
                actions::share();
                false
            }
            BareKey::Char('w') => {
                if let Some(agent) = self.selected_agent().cloned() {
                    self.worktree(&agent);
                }
                false
            }
            // The same project, here: a workspace on that code in the session you
            // are already in, without moving the agent that is working on it.
            BareKey::Char('o') => {
                if let Some(agent) = self.selected_agent().cloned() {
                    self.hand_off(&agent);
                }
                false
            }
            // Close what the cursor is on: a row takes its panes with it, a
            // pane inside an opened row goes on its own. Panes in another
            // session are not ours to close, so `d` does not arm on them.
            BareKey::Char('d') => self.arm(Pending::Close, armed),
            // Ctrl-C to the agent without going to it: the reason to watch a
            // runaway is to stop it.
            BareKey::Char('c') => self.arm(Pending::Interrupt, armed),
            // Only what needs you. The list is a status board; this is the
            // question it exists to answer, so it gets one key.
            BareKey::Char('!') => {
                self.only_blocked = !self.only_blocked;
                self.rebuild();
                true
            }
            BareKey::Char('p') => {
                if let (Some(agent), Some(url), Some(frame)) = (
                    self.selected_agent().cloned(),
                    self.own_url.clone(),
                    self.popup_frame,
                ) {
                    actions::preview(&agent, &url, &self.config, frame);
                }
                false
            }
            _ => false,
        }
    }

    fn move_cursor(&mut self, delta: isize) -> bool {
        if self.agents.is_empty() {
            return false;
        }

        let last = self.agents.len() - 1;
        let next = self.cursor().saturating_add_signed(delta).min(last);
        self.selected = Some(Selection::of(&self.agents[next]));
        true
    }

    /// Closes the selection, and puts something back on screen if it was what
    /// you were looking at.
    /// Has Zellij draw the peeked pane itself, live and in colour, above the
    /// line saying how to close it (0.46). Watching only: the keys stay ours,
    /// and the agent is not resized to fit a peek. A pane on another machine
    /// is not one Zellij can reach, and is read over ssh instead.
    fn mirror(&mut self, rows: usize, cols: usize) -> bool {
        let Some((session, pane)) = self.config.peek.clone() else {
            return false;
        };
        if !self.config.peek_host.is_empty()
            || self.mirror_closed
            || self.permissions != Permissions::Granted
            || rows < 2
        {
            return false;
        }
        if self.mirrored != Some((rows, cols)) {
            // Inside the frame a popup draws, which is where `render` drew
            // everything else.
            let inset = usize::from(self.config.popup);
            set_live_view(Some(LiveView {
                target: PaneAddress::local(session, PaneId::Terminal(pane)),
                x: inset,
                y: inset,
                cols,
                rows: rows - 1,
                resize_allowed: Some(false),
                view_only: true,
            }));
            self.mirrored = Some((rows, cols));
        }
        true
    }

    fn delete(&mut self, agent: &Agent) {
        // Panes on another machine are closed by that machine, which knows which
        // of them are parked.
        if !agent.host.is_empty() {
            actions::ask(&agent.host, &agent.session, "close", Some(agent.pane));
            return;
        }

        let closing: Vec<u32> = match agent.kind {
            // A project takes every row in it, and every row takes its panes.
            Kind::Project { .. } => self
                .rows_of(project::key(agent, &self.arrangement.names))
                .iter()
                .flat_map(|row| self.groups.closing(*row, true))
                .collect(),
            Kind::Row => self.groups.closing(agent.pane, true),
            Kind::Pane { .. } => vec![agent.pane],
        };
        if closing.is_empty() {
            return;
        }
        let slot = self.slot();

        // What takes the slot afterwards, worked out now while what is closing is
        // still in the list: groups hear about the closure on the next pane
        // update, so they cannot be asked once it has happened.
        let successor = self.successor(agent, &closing);

        for pane in &closing {
            close_pane_with_id(PaneId::Terminal(*pane));
        }
        if agent.kind == Kind::Row {
            self.expanded.remove(&(agent.host.clone(), agent.pane));
        }
        // A whole row or project only: closing one pane of a row leaves the row,
        // and the row is still working there.
        if !matches!(agent.kind, Kind::Pane { .. }) {
            self.let_worktrees_go(&closing);
        }
        if let Kind::Project { .. } = agent.kind {
            self.arrangement
                .folded
                .remove(project::key(agent, &self.arrangement.names));
            self.save_order();
        }
        if self.previous_row.is_some_and(|row| closing.contains(&row)) {
            self.previous_row = None;
        }
        // The cursor follows the slot rather than jumping to the top; the next
        // rebuild repairs it if what it lands on is gone too.
        self.selected = successor
            .filter(|_| !matches!(agent.kind, Kind::Pane { .. }))
            .map(|pane| Selection::Row {
                session: self.current_session.clone(),
                pane,
            });

        // Closing what was on screen leaves the workspace empty, and a parked
        // pane does not come back on its own — so show whatever follows it.
        let emptied = slot.is_some_and(|slot| closing.contains(&slot));
        if let Some(target) = successor.filter(|_| emptied) {
            self.groups.show(target);
            actions::show_in_slot(target, None);
            self.took_slot(target);
        }
    }

    /// Puts the layout back when our own pane was folded into a stack and left as
    /// its title line. A resurrected 0.46 session did that whenever its layout
    /// had kept the setup wizard Zellij floats over a new session: the sidebar
    /// came back 160x1, above the slot. Asks for the tab's swap layout by name,
    /// which restores the column - only while this tab is the one on screen,
    /// because the action reaches whichever tab the client is looking at.
    fn unfold(&mut self, sessions: &[SessionInfo]) {
        let folded = match self.config.bar || !self.watched {
            true => None,
            false => snapshot::folded(sessions, self.plugin_id),
        };
        match folded {
            Some(layout) if !self.unfolding && self.permissions == Permissions::Granted => {
                apply_tiled_swap_layout(&layout);
                self.unfolding = true;
            }
            Some(_) => {}
            None => self.unfolding = false,
        }
    }

    /// First press arms, second press does it, and the footer says what "it" is.
    /// Anything in another session is not ours to close or signal, so `d` and `c`
    /// do not arm on it.
    fn arm(&mut self, action: Pending, armed: Option<(Pending, Selection)>) -> bool {
        let Some(agent) = self.selected_agent().cloned() else {
            return false;
        };
        // There is no pane here to type Ctrl-C into, and the pipe that could
        // carry it over reaches a sidebar once per client attached there: two
        // Ctrl-Cs end a Claude Code session rather than its turn.
        if action == Pending::Interrupt && !agent.host.is_empty() {
            self.say("not from here: Enter attaches");
            return true;
        }
        let target = Selection::of(&agent);
        let ours = agent.session == self.current_session
            || !agent.host.is_empty()
            || matches!(agent.kind, Kind::Project { .. });

        if armed == Some((action, target.clone())) {
            match action {
                Pending::Close => self.delete(&agent),
                Pending::Interrupt => self.interrupt(&agent),
            }
        } else if ours {
            self.pending = Some((action, target));
        }
        true
    }

    /// Answers an agent that is waiting: what was typed, then Enter, as if typed
    /// into its pane - which is also all an empty answer sends, for a prompt
    /// whose default is the answer. Checked again here, because a second has
    /// passed since `R` and the agent may have moved on.
    ///
    /// Another session's pane is written to by its own server, which Zellij
    /// asks on our behalf (0.46); a session on another machine is out of reach.
    fn reply(&mut self, session: &str, pane: u32, answer: &str) {
        let still_waiting = self.agents.iter().any(|agent| {
            agent.pane == pane
                && agent.session == session
                && agent.host.is_empty()
                && agent.status == Status::NeedsInput
        });
        if self.config.reply && still_waiting {
            let answer = format!("{answer}\r").into_bytes();
            write_to_session_pane(session, PaneId::Terminal(pane), answer);
        }
    }

    /// Interrupts the agent: the byte Ctrl-C puts on the terminal, which makes
    /// the tty signal whatever is in the foreground. The pane stays; only what it
    /// is running stops.
    ///
    /// `send_sigint_to_pane_id` is the obvious call and does not work here. It
    /// signals the pane's own child (`pty.rs`, `send_sigint_to_pane`), which is
    /// the shell — and an interactive shell ignores SIGINT, so the agent under it
    /// carries on. Measured: a `sleep` in the pane survived it untouched.
    fn interrupt(&mut self, agent: &Agent) {
        for pane in self.interrupting(agent) {
            write_to_pane_id(vec![INTERRUPT], PaneId::Terminal(pane));
        }
    }

    /// A row means its agent, a pane means itself, and a project means every
    /// agent in it.
    fn interrupting(&self, agent: &Agent) -> Vec<u32> {
        match agent.kind {
            Kind::Project { .. } => self.rows_of(project::key(agent, &self.arrangement.names)),
            Kind::Row | Kind::Pane { .. } => vec![agent.pane],
        }
    }

    /// What should take the slot when these panes are gone: the row below a
    /// closed row, another pane of the row when one pane went, and for a project
    /// the first row that is not going with it.
    fn successor(&self, agent: &Agent, closing: &[u32]) -> Option<u32> {
        let row = match agent.kind {
            Kind::Pane { .. } => {
                return self
                    .groups
                    .group_of(agent.pane)
                    .and_then(|group| group.members.iter().find(|member| **member != agent.pane))
                    .copied()
            }
            Kind::Row => agent::row_after(&self.agents, &self.current_session, agent.pane)
                .map(|row| row.pane),
            Kind::Project { .. } => self
                .agents
                .iter()
                .find(|other| {
                    other.kind == Kind::Row && self.is_here(other) && !closing.contains(&other.pane)
                })
                .map(|other| other.pane),
        };
        row.map(|row| self.groups.current_of(row).unwrap_or(row))
    }

    /// A keystroke while a name is being typed. Enter keeps it, Esc drops it,
    /// and anything else is either a letter or ignored.
    fn type_into(&mut self, field: Field, mut typed: String, key: BareKey) -> bool {
        match key {
            BareKey::Enter => match &field {
                Field::Project(project) => self.name_project(&project.clone(), typed.trim()),
                Field::Hosts => self.watch_hosts(&typed),
                Field::Session => self.rename_session(typed.trim()),
                Field::Reply(session, pane) => self.reply(session, *pane, &typed),
            },
            // Dropped: what was being typed was taken on the way in.
            BareKey::Esc => {}
            BareKey::Backspace => {
                typed.pop();
                self.typing = Some((field, typed));
            }
            BareKey::Char(letter) => {
                typed.push(letter);
                self.typing = Some((field, typed));
            }
            _ => self.typing = Some((field, typed)),
        }
        true
    }

    /// Names the session after the folder it was started in, once.
    ///
    /// Only when Zellij made the name up: a session someone called `api` meant
    /// it. Renaming is safe because of the alias `rename_session` keeps - the
    /// agents already running keep reporting under the old name and are still
    /// found.
    fn name_after_folder(&mut self) {
        if !self.config.folder_name || self.folder_named || self.current_session.is_empty() {
            return;
        }
        self.folder_named = true;
        if !scan::looks_generated(&self.current_session) {
            return;
        }

        let cwd = get_plugin_ids().initial_cwd;
        let Some(folder) = cwd
            .file_name()
            .map(|folder| folder.to_string_lossy().into_owned())
            .filter(|folder| !folder.is_empty())
        else {
            return;
        };

        // A second session in the same folder is a second session, not a fight
        // over the name.
        let mut name = folder.clone();
        for next in 2..10 {
            if !self.live_sessions.contains(&name) {
                break;
            }
            name = format!("{folder}-{next}");
        }
        self.rename_session(&name);
    }

    /// Renames this session, and remembers what it was called.
    ///
    /// The remembering is the whole trick. A pane's `ZELLIJ_SESSION_NAME` is
    /// fixed when it spawns, so every agent already running keeps writing state
    /// under the old name — and an agent whose session is not live is one
    /// `panes::reconcile` drops. Keeping the old name as an alias is what lets
    /// those files still count as this session's.
    fn rename_session(&mut self, name: &str) {
        let name = name.trim();
        let taken = self.live_sessions.iter().any(|live| live == name);
        if name.is_empty() || name == self.current_session || name.contains('/') || taken {
            return;
        }

        let was = std::mem::replace(&mut self.current_session, name.to_owned());
        // Everything this session was called, not just the last thing: rename
        // twice and the first name's panes are still reporting.
        let mut names = self.arrangement.aliases.remove(&was).unwrap_or_default();
        names.push(was);
        self.arrangement
            .aliases
            .insert(name.to_owned(), names.clone());

        // The per-session records move with the name, or the rows would look
        // like another session's the moment this one saved.
        if let Some(rows) = self.arrangement.groups.remove(&names[names.len() - 1]) {
            self.arrangement.groups.insert(name.to_owned(), rows);
        }
        if let Some(hosts) = self.arrangement.hosts.remove(&names[names.len() - 1]) {
            self.arrangement.hosts.insert(name.to_owned(), hosts);
        }

        rename_session(name);
        self.answer_to_old_names();
        self.save_session();
        self.rebuild();
    }

    /// Replaces the watched machines with the list as typed.
    ///
    /// A host that has just been dropped takes its rows with it immediately —
    /// they were only ever its answer to a question we have stopped asking.
    fn watch_hosts(&mut self, typed: &str) {
        let hosts: Vec<String> = typed
            .split(',')
            .map(|host| host.trim().to_owned())
            .filter(|host| !host.is_empty())
            .collect();

        if hosts.is_empty() {
            self.arrangement.hosts.remove(&self.current_session);
        } else {
            self.arrangement
                .hosts
                .insert(self.current_session.clone(), hosts);
        }
        // Sessions that have gone take their hosts with them, or the file grows
        // a line for every session that ever watched anything.
        let live = self.live_sessions.clone();
        let current = self.current_session.clone();
        self.arrangement
            .hosts
            .retain(|session, _| *session == current || live.contains(session));

        let watched = self.hosts();
        self.remote.retain(|host, _| watched.contains(host));
        self.hosts_in.retain(|host, _| watched.contains(host));

        self.save_session();
        self.rebuild();
    }

    /// Every machine to ask: the ones a layout named, and the ones you added.
    fn hosts(&self) -> Vec<String> {
        let mut hosts = self.config.hosts.clone();
        for host in self
            .arrangement
            .hosts
            .get(&self.current_session)
            .into_iter()
            .flatten()
        {
            if !hosts.contains(host) {
                hosts.push(host.clone());
            }
        }
        hosts
    }

    /// Calls a project something, which is also how two of them become one: the
    /// name goes on every git root inside it, so anything started in any of them
    /// lands here from now on. An empty name takes the roots back to being
    /// themselves.
    fn name_project(&mut self, project: &str, name: &str) {
        let Some(mut roots) = self.project_roots.get(project).cloned() else {
            return;
        };

        // Anything already called this joins it. "Two projects with the same
        // name are one" has to mean the name on screen: a project still keyed by
        // its path shows the last part of that path, so naming another one
        // `dotfiles` when a `~/code/dotfiles` is sitting there has to merge them,
        // or you get two identical-looking headers and no way to tell why.
        if !name.is_empty() {
            for (key, others) in &self.project_roots {
                if project::display(key) == name {
                    roots.extend(others.iter().cloned());
                }
            }
        }

        for root in roots {
            if name.is_empty() {
                self.arrangement.names.remove(&root);
            } else {
                self.arrangement.names.insert(root, name.to_owned());
            }
        }

        // Follow the project to whatever it is called now.
        self.selected = (!name.is_empty()).then(|| Selection::Project(name.to_owned()));
        self.save_order();
        self.rebuild();
    }

    /// Moves the selected project among projects, or the selected row among the
    /// rows of its project. Panes inside a row keep the order they joined in.
    ///
    /// Against what is on screen, not against what is remembered: the order you
    /// are looking at is the one you are rearranging.
    fn shift_selection(&mut self, down: bool) -> bool {
        let Some(agent) = self.selected_agent().cloned() else {
            return false;
        };

        match agent.kind {
            Kind::Project { .. } => {
                let natural: Vec<String> = self
                    .agents
                    .iter()
                    .filter(|other| matches!(other.kind, Kind::Project { .. }))
                    .map(|other| project::key(other, &self.arrangement.names).to_owned())
                    .collect();
                let key = project::key(&agent, &self.arrangement.names).to_owned();
                order::shift(&mut self.arrangement.projects, &natural, &key, down);
            }
            Kind::Row => {
                let project = project::key(&agent, &self.arrangement.names).to_owned();
                let natural: Vec<(String, u32)> = self
                    .agents
                    .iter()
                    .filter(|other| {
                        other.kind == Kind::Row
                            && project::key(other, &self.arrangement.names) == project
                    })
                    .map(|other| (other.session.clone(), other.pane))
                    .collect();
                let key = (agent.session.clone(), agent.pane);
                let remembered = self.arrangement.rows.entry(project).or_default();
                order::shift(remembered, &natural, &key, down);
            }
            // A pane's place in its row is the order it joined in, which is the
            // only thing `v` can cycle through predictably.
            Kind::Pane { .. } => return false,
        }

        self.save_order();
        self.rebuild();
        true
    }

    /// Puts back the grouping the file remembers, once, when both it and a real
    /// pane list have arrived: by pane id after a reload, and from the snapshot
    /// after a restart.
    ///
    /// Here rather than where the file lands, because a remembered id means
    /// nothing without the panes to check it against — and `here` is the only
    /// moment those are true.
    fn restore_groups(&mut self, here: &[u32]) {
        // The boot id and the arrangement are asked for separately and land in
        // either order. Deciding before the boot id had landed read as "another
        // boot", gave up for good, and the next save wrote the panes ungrouped
        // over what was remembered: a reload took a row of four apart into four.
        if !self.order_loaded
            || !self.boot_known
            || self.groups_restored
            || here.is_empty()
            || !self.manages_rows()
        {
            return;
        }
        self.groups_restored = true;

        match self.arrangement.runs.get(&self.current_session) {
            // The first run under this name, as far as anything here knows.
            None => {}
            Some(run) if run.is(&self.run) => {
                // Only around panes this session actually has: an id from a
                // session that is gone would otherwise drag a stranger into a row.
                let remembered = self
                    .arrangement
                    .groups
                    .get(&self.current_session)
                    .cloned()
                    .unwrap_or_default();
                let live: Vec<Vec<u32>> = remembered
                    .iter()
                    .map(|members| {
                        members
                            .iter()
                            .copied()
                            .filter(|member| here.contains(member))
                            .collect()
                    })
                    .collect();
                self.groups.restore(&live);
            }
            // A new session under a name Zellij made up before. It draws from a
            // few thousand and only avoids those it still keeps a session for,
            // so the record is another session's, often in another directory:
            // restoring it opened that session's panes behind a new agent. The
            // snapshot stays, for the palette to offer.
            Some(_)
                if self.brought_back != Some(true)
                    && scan::looks_generated(&self.current_session) =>
            {
                self.arrangement.hosts.remove(&self.current_session);
                self.arrangement.aliases.remove(&self.current_session);
            }
            // Another server: Zellij resurrected this session, or it was started
            // again under a name someone chose, that had groups. Its pane ids are
            // somebody else's - Zellij hands the same numbers out again, and
            // grouping by them would bundle unrelated panes - and what it had is
            // the snapshot its last run kept, which is what to come back to.
            // Waiting to be asked meant coming back to the one pane Zellij keeps
            // on screen, and knowing to type `restore` in the palette.
            // The `@` with no stamp after it: a session may have one in its name.
            Some(_) => self.restore_workspace(&format!("{}@", self.current_session)),
        }
    }

    /// The panes of this session running an agent, by what is in the
    /// foreground. Asked once per pane and kept; the tick refreshes one a turn.
    /// Only the sidebar keeping the rows asks - a round-trip per pane is not
    /// for every instance.
    fn running_agents(&mut self) -> BTreeSet<(String, u32)> {
        if !self.manages_rows() {
            return BTreeSet::new();
        }
        let ours: Vec<u32> = self
            .panes
            .iter()
            .filter(|pane| pane.session == self.current_session)
            .map(|pane| pane.pane)
            .collect();
        let mut found = BTreeSet::new();
        for pane in ours {
            let command = self
                .running
                .entry(pane)
                .or_insert_with(|| {
                    get_pane_running_command(PaneId::Terminal(pane)).unwrap_or_default()
                })
                .clone();
            if panes::runs_an_agent(&command, &self.config.agents) {
                found.insert((self.current_session.clone(), pane));
            }
        }
        found
    }

    /// What Zellij says a pane runs now, for whichever of the caches hold it.
    /// Updated in place rather than dropped for the next rebuild to ask:
    /// rebuilds skip unchanged scans, so a change says so (`last_scan`), and an
    /// agent with no hook went unnoticed for longer than it worked.
    fn heard_command(&mut self, pane: u32, command: Vec<String>) {
        let mut moved = false;
        if let Some(program) = self.programs.get_mut(&pane) {
            let name = panes::program_name(&command, "");
            moved |= *program != name;
            *program = name;
        }
        if let Some(running) = self.running.get_mut(&pane) {
            moved |= *running != command;
            *running = command;
        }
        if moved {
            self.last_scan = None;
        }
    }

    /// Reads one unhooked agent's screen every other tick, each in turn: one
    /// fork, and only while there is an agent no hook speaks for.
    fn read_unhooked(&mut self) {
        self.read_turn += 1;
        if !self.manages_rows() || self.unhooked.is_empty() || self.read_turn % 2 == 1 {
            return;
        }
        let pane = self.unhooked[(self.read_turn / 2) as usize % self.unhooked.len()];
        let command = scan::screen_command(&self.current_session, pane);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(
            &words,
            BTreeMap::from([
                (scan::CONTEXT_KEY.to_owned(), scan::CONTEXT_READ.to_owned()),
                (scan::CONTEXT_PANE.to_owned(), pane.to_string()),
            ]),
        );
    }

    /// Says an agent finished - unless its row is already read, which means
    /// someone was looking at it as it finished and needs no telling. From the
    /// looks, not from the list: a folded project's rows are not in it.
    fn notify_finished(&self, finished: &Agent) {
        let row = match self.is_here(finished) {
            true => self.row_in(Some(finished.pane)).unwrap_or(finished.pane),
            // Another session's sidebar says its own.
            false if self.config.scope == Scope::Session => return,
            false => finished.pane,
        };
        let looked = self.seen.get(&(finished.session.clone(), row));
        if looked.is_none_or(|looked| finished.reported_at > *looked) {
            actions::notify(&self.config.notify, finished, "finished");
        }
    }

    /// Reads the arrangement, once. It outlives the plugin, so a reload - or
    /// tomorrow - finds the projects where you left them.
    fn read_order(&mut self) {
        if self.order_read {
            return;
        }
        self.order_read = true;
        let command = scan::read_order_command();
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        let context =
            BTreeMap::from([(scan::CONTEXT_KEY.to_owned(), scan::CONTEXT_ORDER.to_owned())]);
        run_command(&words, context);
    }

    /// Puts the remembered rows back and writes the live ones down, as soon as
    /// both halves of the answer - the arrangement and the boot it was written
    /// in - have landed, not only on a pane update. Updates stop coming once the
    /// pane list is quiet, which after a reload it is at once, so a row of three
    /// sat apart as three until something unrelated moved.
    fn settle_rows(&mut self) {
        let here: Vec<u32> = self
            .panes
            .iter()
            .filter(|pane| pane.session == self.current_session)
            .map(|pane| pane.pane)
            .collect();
        self.restore_groups(&here);
        self.fill_first_row(&here);
    }

    /// Keeps the written-down grouping in step with the live one.
    ///
    /// Here rather than at every place that changes a row, because reconciling
    /// is the moment the grouping is *true* — and it writes only when the answer
    /// changed, which is when a pane is added or closed rather than every tick.
    fn remember_groups(&mut self) {
        // Whichever instance wrote last would be what a reload restored - and
        // nothing is written before restoring has had its turn, or the grouping
        // still waiting to be put back is the first thing overwritten.
        if !self.order_loaded || !self.groups_restored || !self.manages_rows() {
            return;
        }
        // Not halfway through a restore either: killed then, the half would be
        // the newest snapshot, and the next run would come back to it.
        if !self.restoring.is_empty() || !self.filling.is_empty() {
            return;
        }
        let rows = self.groups.remember();
        let workspace = self.workspace();
        let mine = |snapshot: &&order::Snapshot| {
            Some(snapshot.stamp) == self.snapshot_at && snapshot.session == self.current_session
        };
        // Every rebuild asks, so "nothing to keep" has to count as unchanged too,
        // or a session with no rows to describe writes its file every second.
        let kept = self.arrangement.workspaces.iter().find(mine);
        let same = self.arrangement.groups.get(&self.current_session) == Some(&rows)
            && kept.map_or(workspace.is_empty(), |snapshot| snapshot.rows == workspace)
            && self.arrangement.runs.get(&self.current_session) == Some(&self.run);
        if same {
            return;
        }
        self.arrangement
            .runs
            .insert(self.current_session.clone(), self.run.clone());
        self.arrangement
            .groups
            .insert(self.current_session.clone(), rows);

        // Our own entry is the *live* record and is replaced; every other one is
        // a snapshot of a session that is no longer running that way, and is left
        // alone. That separation is the whole point: a sidebar that started after
        // a restart - of the machine or of the session - must not overwrite the
        // rows it is there to bring back.
        self.arrangement
            .workspaces
            .retain(|snapshot| !mine(&snapshot));
        if !workspace.is_empty() {
            // The plugin's own clock: the scan's is zero for a sidebar's first
            // second, and a snapshot stamped zero sorts last and is pruned first.
            let stamp = unix_now();
            self.arrangement.workspaces.push(order::Snapshot {
                boot: self.run.boot.clone(),
                session: self.current_session.clone(),
                stamp,
                rows: workspace,
            });
            // From here on this run keeps that one up to date rather than
            // starting another.
            self.snapshot_at = Some(stamp);
        }
        // Newest first, and only a few: boot ids cannot be put in order, so the
        // stamp is what says which restart was which, and a machine restarts a
        // lot more often than anyone wants to scroll.
        self.arrangement
            .workspaces
            .sort_by_key(|snapshot| std::cmp::Reverse(snapshot.stamp));
        // Only ours are ours to prune: the rest live in other sessions' files and
        // are only in memory because they were read from them.
        let mut kept = 0;
        self.arrangement.workspaces.retain(|snapshot| {
            if snapshot.session != self.current_session {
                return true;
            }
            kept += 1;
            kept <= SNAPSHOTS
        });
        // A session that is gone takes its rows with it: pane ids mean nothing
        // without it, and otherwise the file grows a block per session forever.
        self.arrangement.groups.retain(|session, _| {
            *session == self.current_session || self.live_sessions.contains(session)
        });
        self.save_session();
    }

    /// Whether this exact request has already been carried out.
    fn answered(&self, asked_at: u64, path: &str) -> bool {
        self.answered
            .as_ref()
            .is_some_and(|(when, what)| *when == asked_at && what == path)
    }

    /// Queues the rows a workspace remembers, skipping the ones already here.
    ///
    /// Skipping by directory: restoring twice should not be twice the panes, and
    /// after a restart the rows that Zellij itself brought back are exactly the
    /// ones whose directory is already open.
    fn restore_workspace(&mut self, workspace: &str) {
        // `<session>@<stamp>` when the palette said which one, and a bare name
        // from anything older or hand-written.
        let (workspace, wanted) = match workspace.rsplit_once('@') {
            Some((session, stamp)) => (session, stamp.parse::<u64>().ok()),
            None => (workspace, None),
        };
        // The one asked for, else the newest - and any snapshot beats the record
        // this session is keeping, which is the one it already has on screen.
        let snapshot = self
            .arrangement
            .workspaces
            .iter()
            .find(|snapshot| {
                snapshot.session == workspace
                    && wanted.is_some_and(|wanted| snapshot.stamp == wanted)
            })
            .or_else(|| {
                self.arrangement
                    .workspaces
                    .iter()
                    .filter(|snapshot| {
                        snapshot.session == workspace && Some(snapshot.stamp) != self.snapshot_at
                    })
                    .max_by_key(|snapshot| snapshot.stamp)
            })
            .or_else(|| {
                self.arrangement
                    .workspaces
                    .iter()
                    .find(|snapshot| snapshot.session == workspace)
            });
        let Some(rows) = snapshot.map(|snapshot| snapshot.rows.clone()) else {
            return;
        };
        // What this session already has, by the directory each row works in, and
        // the rows nothing can place yet, by the name their title gives.
        let primaries: Vec<u32> = self.groups.rows().map(|(primary, _)| primary).collect();
        let mut here: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut strangers: Vec<(u32, Option<String>)> = Vec::new();
        let commands: BTreeMap<u32, String> = self
            .panes
            .iter()
            .filter(|pane| pane.session == self.current_session && !pane.command.is_empty())
            .filter(|pane| primaries.contains(&pane.pane))
            .map(|pane| (pane.pane, pane.command.clone()))
            .collect();
        for primary in primaries {
            match self.row_cwd(primary).or_else(|| self.read_cwd(primary)) {
                Some(cwd) => here.entry(cwd).or_default().push(primary),
                None => {
                    let name = self
                        .panes
                        .iter()
                        .find(|pane| pane.session == self.current_session && pane.pane == primary)
                        .and_then(|pane| format::own_title(&pane.title))
                        .map(str::to_owned);
                    strangers.push((primary, name));
                }
            }
        }
        // Rows waiting their turn stand in as well. They are built one per tick,
        // so a second ask arriving in between saw none of them and queued the
        // lot again.
        let mut queued: BTreeMap<String, usize> = BTreeMap::new();
        for row in &self.restoring {
            *queued.entry(row.cwd.clone()).or_default() += 1;
        }

        let plan = order::restore(
            rows,
            here,
            strangers,
            queued,
            &self.arrangement.names,
            &commands,
        );
        for (primary, row) in plan.stand_ins {
            // A pane that cannot say where it works is told, so it is named and
            // filed by its group's directory until it is started and can.
            let cwd = self.cwds.entry(primary).or_default();
            if !cwd.starts_with('/') {
                cwd.clone_from(&row.cwd);
            }
            // If it came back alone it gets this row's companions, rather than
            // staying a pane on its own, which is what a resurrected session
            // looks like; and those, not the layout's, are the ones it is owed.
            if row.panes.len() > 1 && self.groups.members_of(primary).len() == 1 {
                self.filling.push((primary, row));
                self.filled = true;
            }
        }
        self.restoring.extend(plan.build);
    }

    /// Asks where a pane works, keeping the answer only when there is one: a
    /// command Zellij resurrected has not started, and has nowhere to report.
    fn read_cwd(&mut self, pane: u32) -> Option<String> {
        let cwd = get_pane_cwd(PaneId::Terminal(pane))
            .ok()?
            .to_string_lossy()
            .into_owned();
        cwd.starts_with('/').then(|| {
            self.cwds.insert(pane, cwd.clone());
            cwd
        })
    }

    /// One row per tick. Nine panes in a single event is a burst of opens and
    /// hides against a pane list that only refreshes once a second — which is
    /// how the workspace ended up split between two rows the last time
    /// something opened panes faster than Zellij reported them.
    ///
    /// Each one parked, so what you came back to stays on screen while the rest
    /// of the session fills in around it in the list.
    fn restore_next_row(&mut self) {
        // Filling first: those panes are already here, and giving them their
        // companions is what makes them a row again.
        if !self.filling.is_empty() {
            let (head, row) = self.filling.remove(0);
            self.park_companions(head, &row.cwd, &row.panes);
            return;
        }
        if self.restoring.is_empty() {
            return;
        }
        let row = self.restoring.remove(0);
        self.park_group(&row.cwd, &row.panes);
    }

    /// This session's rows as something a restart cannot invalidate: per row, the
    /// directory it worked in and the programs its panes ran.
    ///
    /// A pane whose program is not known yet falls back to the layout's template
    /// at the same position — which is the right answer for the rows that came
    /// out of that template, and a plain shell for the rest.
    /// Where a row works, if anything can say yet. A pane Zellij resurrected is
    /// suspended until you press Enter, and a command that has not started has
    /// no working directory - so this is `None` for exactly the rows a restore
    /// cannot place by directory.
    fn row_cwd(&self, primary: u32) -> Option<String> {
        self.rows_here
            .iter()
            .find(|(_, row)| row.pane == primary)
            .map(|(_, row)| row.cwd.clone())
            .filter(|cwd| cwd.starts_with('/'))
            .or_else(|| self.cwds.get(&primary).cloned())
            .filter(|cwd| cwd.starts_with('/'))
    }

    fn workspace(&self) -> Vec<order::Workspace> {
        self.groups
            .rows()
            .filter_map(|(primary, _)| {
                let members = self.groups.members_of(primary).to_vec();
                let cwd = self.row_cwd(primary)?;

                let panes = members
                    .iter()
                    .enumerate()
                    .map(|(at, member)| {
                        self.resumes
                            .get(member)
                            .or_else(|| self.programs.get(member).filter(|p| !p.is_empty()))
                            .cloned()
                            .unwrap_or_else(|| {
                                self.config.group.get(at).cloned().unwrap_or_default()
                            })
                    })
                    .collect();
                Some(order::Workspace { cwd, panes })
            })
            .collect()
    }

    /// Writes both halves of the arrangement out: for a change to what every
    /// sidebar shares, which is rare — and last writer wins, which is the right
    /// answer when two sidebars disagree about where a project belongs.
    fn save_order(&mut self) {
        self.saving = 2;
        let shared = order::encode(&self.arrangement);
        let command = scan::write_order_command(&shared);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(&words, BTreeMap::new());

        self.save_session();
    }

    /// This session's own half, which nobody else writes. All that a row opening
    /// or closing changes: writing the shared half too put back this sidebar's
    /// copy of it, over names and an order given in another session since.
    fn save_session(&self) {
        if self.current_session.is_empty() {
            return;
        }
        let mine = order::encode_session(&self.arrangement, &self.current_session);
        let command = scan::write_session_command(&self.current_session, &mine);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(&words, BTreeMap::new());
    }

    /// The rows in the order you asked for: projects first, each project's rows
    /// inside it, and anything nobody has moved left where the sort put it.
    ///
    /// One pass over the flat list, before the panes and the headers go in:
    /// grouping keeps the relative order it is given, so arranging the rows here
    /// arranges the projects too.
    fn arranged(&self, rows: Vec<Agent>) -> Vec<Agent> {
        if self.arrangement.projects.is_empty() && self.arrangement.rows.is_empty() {
            return rows;
        }

        let mut projects: Vec<String> = Vec::new();
        for row in rows.iter().filter(|row| row.kind == Kind::Row) {
            let key = project::key(row, &self.arrangement.names).to_owned();
            if !projects.contains(&key) {
                projects.push(key);
            }
        }
        let projects = order::arrange(projects, &self.arrangement.projects, String::clone);

        let mut wanted: Vec<(String, u32)> = Vec::new();
        for project in &projects {
            let mine: Vec<(String, u32)> = rows
                .iter()
                .filter(|row| {
                    row.kind == Kind::Row && project::key(row, &self.arrangement.names) == project
                })
                .map(|row| (row.session.clone(), row.pane))
                .collect();
            let remembered = self
                .arrangement
                .rows
                .get(project)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            wanted.extend(order::arrange(mine, remembered, Clone::clone));
        }

        order::arrange(rows, &wanted, |row| (row.session.clone(), row.pane))
    }

    /// Moves the cursor to the next project header, wrapping at the ends.
    fn jump_project(&mut self, delta: isize) -> bool {
        let headers: Vec<usize> = self
            .agents
            .iter()
            .enumerate()
            .filter(|(_, agent)| matches!(agent.kind, Kind::Project { .. }))
            .map(|(at, _)| at)
            .collect();
        let here = self.cursor();

        let target = if delta > 0 {
            headers.iter().find(|at| **at > here).or(headers.first())
        } else {
            headers
                .iter()
                .rev()
                .find(|at| **at < here)
                .or(headers.last())
        };
        let Some(target) = target.and_then(|at| self.agents.get(*at)) else {
            return false;
        };
        self.selected = Some(Selection::of(target));
        true
    }

    /// What an armed key would take, so the second press is never a surprise —
    /// and, with nothing armed, what the list is currently hiding.
    fn prompt(&self) -> Option<String> {
        if let Some((field, typed)) = self.typing.as_ref() {
            let what = match field {
                Field::Project(_) => "name",
                Field::Hosts => "hosts",
                Field::Session => "session",
                Field::Reply(..) => "reply",
            };
            return Some(format!("{what}: {typed}▏"));
        }
        let Some((action, selection)) = self.pending.as_ref() else {
            return self.only_blocked.then(|| "⚠ only — ! shows all".to_owned());
        };
        let agent = self.agents.get(self.find(selection)?)?;

        if *action == Pending::Interrupt {
            return Some(match self.interrupting(agent).len() {
                0 | 1 => format!("interrupt {}? c", agent.label()),
                agents => format!("interrupt {} ×{agents}? c", agent.label()),
            });
        }

        let panes = match agent.kind {
            Kind::Project { .. } => self
                .rows_of(project::key(agent, &self.arrangement.names))
                .iter()
                .map(|row| self.groups.closing(*row, true).len())
                .sum(),
            Kind::Row => self.groups.closing(agent.pane, true).len(),
            Kind::Pane { .. } => 1,
        };
        Some(match panes {
            0 | 1 => format!("close {}? d", agent.label()),
            panes => format!("close {} +{}? d", agent.label(), panes - 1),
        })
    }

    /// What to call a row when telling someone else about it.
    ///
    /// From the directory, never from `label`: that falls back to the pane's own
    /// title, which this plugin sets — so a published name would be the name it
    /// last published, and the first one it published was a status glyph.
    fn row_name(&self, primary: u32) -> String {
        let named = self
            .agents
            .iter()
            .find(|agent| agent.pane == primary)
            .map(|agent| project::display(project::root(agent)).to_owned())
            .unwrap_or_default();

        if named.is_empty() {
            self.current_session.clone()
        } else {
            named
        }
    }

    /// Publishes this machine's rows for a sidebar elsewhere, when they change.
    fn publish_rows(&mut self) {
        if !self.config.remote {
            return;
        }
        let rows: Vec<scan::Row> = self
            .groups
            .rows()
            .filter_map(|(primary, panes)| {
                Some(scan::Row {
                    session: self.current_session.clone(),
                    primary,
                    current: self.groups.current_of(primary)?,
                    panes,
                    name: self.row_name(primary),
                })
            })
            .collect();

        // Named after what runs in them, the same way an opened row is named
        // here: a shell says nothing, so it borrows the row's own name.
        let members: Vec<scan::Member> = rows
            .iter()
            .flat_map(|row| {
                let label = self.row_name(row.primary);
                self.groups
                    .members_of(row.primary)
                    .iter()
                    .map(|pane| scan::Member {
                        session: row.session.clone(),
                        primary: row.primary,
                        pane: *pane,
                        name: self
                            .programs
                            .get(pane)
                            .filter(|program| !program.is_empty())
                            .cloned()
                            .unwrap_or_else(|| label.clone()),
                    })
                    .collect::<Vec<_>>()
            })
            .collect();

        if (rows.clone(), members.clone()) == self.published {
            return;
        }
        self.published = (rows.clone(), members.clone());
        let command = scan::publish_rows_command(&rows, &members);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(&words, BTreeMap::new());
    }

    /// Names our pane, once. Renaming needs ChangeApplicationState, and
    /// permissions arrive asynchronously, so `load` is too early — a command
    /// issued before the grant is denied in silence.
    fn name_self(&mut self) {
        if self.named || self.permissions != Permissions::Granted {
            return;
        }
        self.named = true;
        rename_plugin_pane(self.plugin_id, &self.config.title);
    }

    /// One row per group, named by the group's primary.
    ///
    /// Anything in another session is left alone — grouping is a workspace idea,
    /// and a remote agent is a row on its own by definition.
    fn group_rows(&mut self, agents: Vec<Agent>) -> Vec<Agent> {
        // Panes with no agent reporting on them still need a name for their row.
        let plain = panes::list_panes(&self.panes, &[], &self.current_session);
        let (local, remote): (Vec<Agent>, Vec<Agent>) =
            agents.into_iter().partition(|agent| self.is_here(agent));

        let mut rows: Vec<Agent> = self
            .groups
            .rows()
            .filter_map(|(primary, members)| {
                let mut row = local
                    .iter()
                    .find(|agent| agent.pane == primary)
                    .or_else(|| plain.iter().find(|entry| entry.pane == primary))
                    .cloned()?;
                // How many panes it owns, which the row says when it is more
                // than one. Set for rows on other machines from what they
                // publish, and never set here - so no row on this machine
                // ever said it.
                row.panes = members.max(1);
                Some(row)
            })
            .collect();

        // What is running in each pane of an expanded row, asked once per pane.
        let expanded: Vec<u32> = self
            .expanded
            .iter()
            .filter(|(host, _)| host.is_empty())
            .flat_map(|(_, primary)| self.groups.members_of(*primary).to_vec())
            .filter(|member| !self.programs.contains_key(member))
            .collect();
        for member in expanded {
            let command = get_pane_running_command(PaneId::Terminal(member)).unwrap_or_default();
            // The fallback is filled in at render time, where the row is known.
            self.programs
                .insert(member, panes::program_name(&command, ""));
        }

        // A row is named after the project it is in. An agent reports its own cwd
        // through the hook; a plain pane has to be asked, because its title is a
        // shell prompt and says whatever the user's prompt says.
        for row in rows.iter_mut().filter(|row| row.cwd.is_empty()) {
            let cwd = match self.cwds.get(&row.pane) {
                Some(cwd) => cwd.clone(),
                None => {
                    let cwd = get_pane_cwd(PaneId::Terminal(row.pane))
                        .map(|cwd| cwd.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.cwds.insert(row.pane, cwd.clone());
                    cwd
                }
            };
            row.cwd = cwd;
        }
        // Nothing resolved a project for these — a plain pane never reported —
        // so ask the same question the hook answers, once per directory. The
        // directory stands in until the answer lands, which is also the answer
        // when there is no marker and no repository.
        for row in rows.iter_mut().filter(|row| row.root.is_empty()) {
            if row.cwd.is_empty() {
                continue;
            }
            match self.roots.get(&row.pane) {
                Some((asked, project)) if *asked == row.cwd => row.root = project.clone(),
                _ => {
                    self.roots
                        .insert(row.pane, (row.cwd.clone(), row.cwd.clone()));
                    row.root = row.cwd.clone();

                    let command = scan::project_command(&row.cwd);
                    let words: Vec<&str> = command.iter().map(String::as_str).collect();
                    run_command(
                        &words,
                        BTreeMap::from([
                            (
                                scan::CONTEXT_KEY.to_owned(),
                                scan::CONTEXT_PROJECT.to_owned(),
                            ),
                            (scan::CONTEXT_PANE.to_owned(), row.pane.to_string()),
                        ]),
                    );
                }
            }
        }

        rows.extend(remote);
        rows
    }

    /// Names each pane in a row `<row> 2/3`, so a pane says where it sits in its
    /// row while the sidebar is folded away or off screen.
    ///
    /// Renaming pins a pane's title, which otherwise follows the running command
    /// — hence `position "false"` for anyone who would rather keep that.
    fn label_positions(&mut self) {
        if !self.config.position || !self.config.solo || !self.manages_rows() {
            return;
        }

        // Only the pane on screen. A hidden pane has been lifted out of the tab
        // and a rename does not reach it — and it does not need one, since the
        // point is telling you where *this* pane sits while you look at it.
        let Some(visible) = self.slot() else { return };
        let Some(group) = self.groups.group_of(visible) else {
            return;
        };
        let (members, primary) = (group.members.clone(), group.primary());

        let Some(index) = members.iter().position(|member| *member == visible) else {
            return;
        };
        // The row's own status, not the visible pane's: what the frame is for is
        // telling you about the agent while you are looking at something else in
        // its row.
        let Some((_, row)) = self.rows_here.iter().find(|(_, row)| row.pane == primary) else {
            return;
        };
        // Named after its directory, never after the pane's own title. `label`
        // falls back to that title, and this *sets* the title — so the name fed
        // the next name and grew by a glyph a tick. Measured on a command pane
        // whose directory could not be read: a frame a few thousand characters
        // wide, redrawn every second, at 134% of a core.
        let label = project::display(project::root(row)).to_owned();
        if label.is_empty() {
            return;
        }
        // Except where the pane on screen reports its own status to Zellij,
        // which then draws it at the end of the frame: `◐ api 1/3 ◐`, twice.
        let reports = self.panes.iter().any(|pane| {
            pane.session == self.current_session && pane.pane == visible && pane.program.is_some()
        });
        let status = match reports {
            true => Status::Pane,
            false => row.status,
        };

        let name = format::pane_title(&label, status, index, members.len(), row.changes);
        if self.positions.get(&visible) == Some(&name) {
            return;
        }
        rename_pane_with_id(PaneId::Terminal(visible), &name);
        self.positions.insert(visible, name);
    }

    /// Splices an expanded row's panes in underneath it.
    ///
    /// After sorting, not before: a child has to stay under its parent, and the
    /// sort has no idea the two are related.
    fn with_expanded_panes(&self, rows: Vec<Agent>) -> Vec<Agent> {
        let mut out = Vec::with_capacity(rows.len());

        for row in rows {
            // Locally the group knows; for a row on another machine, what that
            // machine published is the only thing that does.
            let open = self.expanded.contains(&(row.host.clone(), row.pane));
            let members: Vec<u32> = match (open, row.host.is_empty()) {
                (false, _) => Vec::new(),
                (true, true) if row.session == self.current_session => {
                    self.groups.members_of(row.pane).to_vec()
                }
                (true, true) => Vec::new(),
                (true, false) => self
                    .remote_members(&row.host, &row.session, row.pane)
                    .iter()
                    .map(|member| member.pane)
                    .collect(),
            };
            out.push(row.clone());

            let named: BTreeMap<u32, String> = if row.host.is_empty() {
                BTreeMap::new()
            } else {
                self.remote_members(&row.host, &row.session, row.pane)
                    .into_iter()
                    .map(|member| (member.pane, member.name))
                    .collect()
            };

            let members: Vec<u32> = members
                .into_iter()
                .filter(|member| *member != row.pane)
                .collect();
            // Which one closes the branch, worked out before the loop: the row's
            // primary is filtered out above, so "the last member" is not
            // necessarily the last of the group.
            let last = members.len().saturating_sub(1);
            for (at, member) in members.into_iter().enumerate() {
                // What is running in it, not the pane title: a shell's title is
                // its prompt, which is the row's own name three times over.
                // From the cache `group_rows` filled a moment ago — asking the
                // host here instead cost one round-trip per hidden pane per
                // rebuild, which on a row of seven is what made j and k crawl.
                let title = named
                    .get(&member)
                    .or_else(|| self.programs.get(&member))
                    .filter(|program| !program.is_empty())
                    .cloned()
                    .unwrap_or_else(|| row.label().to_owned());

                out.push(Agent {
                    pane: member,
                    status: Status::Pane,
                    reported_at: 0,
                    cwd: String::new(),
                    title,
                    panes: 1,
                    depth: 1,
                    // Explicitly, not inherited: `..row.clone()` made every pane
                    // under a row another row, which is what `Enter`, the glyph
                    // and every remote member were reading.
                    kind: Kind::Pane { last: at == last },
                    ..row.clone()
                });
            }
        }
        out
    }

    /// The pane on screen in our tab, which is the one the slot holds.
    fn slot(&self) -> Option<u32> {
        panes::slot(
            &self.panes,
            &self.current_session,
            self.tab?,
            self.showing.map(|(pane, _)| pane),
        )
    }

    /// Whether a pane of this session is one Zellij has listed, now or in the
    /// list before. Both, because the manifest drops a pane for one update as it
    /// is suppressed (`panes::still_alive`).
    fn is_live(&self, pane: u32) -> bool {
        let listed = |panes: &[PaneSnapshot]| {
            panes
                .iter()
                .any(|snapshot| snapshot.session == self.current_session && snapshot.pane == pane)
        };
        listed(&self.panes) || listed(&self.previous_panes)
    }

    /// Records the pane we just put on screen, so the next keypress does not have
    /// to wait a second for the pane list to agree.
    fn took_slot(&mut self, pane: u32) {
        // Four updates is well past the one or two that arrive stale around a
        // show, and short enough that a show which never landed corrects itself.
        self.showing = Some((pane, 4));
    }

    /// Shows one particular pane of a row, rather than whichever the row was
    /// last on.
    fn show_pane(&mut self, pane: u32) {
        let slot = self.slot();
        if let Some(leaving) = self.row_in(slot) {
            let arriving = self.groups.group_of(pane).map(|group| group.primary());
            if arriving != Some(leaving) {
                self.previous_row = Some(leaving);
            }
        }

        self.groups.show(pane);
        actions::show_in_slot(pane, slot);
        self.took_slot(pane);
    }

    /// Opens a row here on the same code, leaving the agent where it is.
    ///
    /// Only for rows on this machine: a directory on another one is a path that
    /// means nothing here, and `Enter` on those already does the honest thing.
    fn hand_off(&mut self, agent: &Agent) {
        let Some(cwd) = self.workdir(agent) else {
            return;
        };

        let slot = self.slot();
        let leaving = self.row_in(slot);
        if let Some(PaneId::Terminal(opened)) = actions::open_at(&cwd, slot, self.config.solo) {
            self.previous_row = leaving.or(self.previous_row);
            self.took_slot(opened);
            self.selected = Some(Selection::Row {
                session: self.current_session.clone(),
                pane: opened,
            });
        }
    }

    /// Where a row works, for starting something beside it. Only on this
    /// machine: a directory on another one is a path that means nothing here.
    fn workdir(&self, agent: &Agent) -> Option<String> {
        if !agent.host.is_empty() {
            return None;
        }
        // A project header hands over its own directory, which is the project.
        // A named project is keyed by its name, which is not a directory - its
        // roots are, and any of them is the project.
        let cwd = match agent.kind {
            Kind::Project { .. } => self
                .project_roots
                .get(project::root(agent))
                .and_then(|roots| roots.iter().next())
                .cloned()
                .unwrap_or_default(),
            _ if agent.cwd.is_empty() => project::root(agent).to_owned(),
            _ => agent.cwd.clone(),
        };
        cwd.starts_with('/').then_some(cwd)
    }

    /// A new row in a fresh worktree of the repository `agent` works in, so
    /// two agents on one repository stop writing over each other's files. The
    /// row opens once git has made it (`worktree_answered`).
    fn worktree(&mut self, agent: &Agent) {
        if let Some(dir) = self.workdir(agent) {
            self.worktree_at(&dir, None);
        }
    }

    /// `call` is the agent API's request this is for, answered once git is.
    fn worktree_at(&mut self, dir: &str, call: Option<&str>) {
        let command = scan::worktree_command(dir);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        let mut context = BTreeMap::from([(
            scan::CONTEXT_KEY.to_owned(),
            scan::CONTEXT_WORKTREE.to_owned(),
        )]);
        if let Some(call) = call {
            context.insert(api::CONTEXT_ID.to_owned(), call.to_owned());
        }
        run_command(&words, context);
    }

    /// What git said about a worktree: made, so the row opens in it; or not, or
    /// kept rather than removed - said, rather than left to look like nothing
    /// happened.
    fn worktree_answered(
        &mut self,
        made: bool,
        exit: Option<i32>,
        stdout: &[u8],
        stderr: &[u8],
        call: Option<String>,
    ) -> bool {
        let reason = String::from_utf8_lossy(stderr)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if let Some(call) = call.and_then(|id| self.calls.remove(&id)) {
            let answer = match (exit == Some(0), &call.request) {
                (true, Ok(Request::NewGroup { run, show, .. })) => {
                    let path = String::from_utf8_lossy(stdout).trim().to_owned();
                    self.new_group(&path, run.as_deref(), *show)
                }
                (false, _) if reason.is_empty() => api::error("no worktree made"),
                _ => api::error(&reason),
            };
            self.write_answer(&call.id, &answer);
            return true;
        }
        match (made, exit == Some(0)) {
            (true, true) => {
                let path = String::from_utf8_lossy(stdout).trim().to_owned();
                self.start_row(Some(&path));
            }
            (true, false) if reason.is_empty() => self.say("no worktree made"),
            (true, false) => self.say(&reason),
            (false, true) => {}
            (false, false) => self.say("worktree kept: it has changes"),
        }
        true
    }

    /// Lets go of the worktrees this sidebar made that only the closing rows
    /// were working in. Git keeps one that holds anything uncommitted, which
    /// `worktree_answered` says. Its branch goes too, unless it has commits.
    fn let_worktrees_go(&mut self, closing: &[u32]) {
        let going: BTreeSet<(String, String)> = self
            .rows_here
            .iter()
            .filter(|(_, row)| closing.contains(&row.pane))
            .filter_map(|(_, row)| project::worktree_of(&row.cwd))
            .map(|(repo, worktree)| (repo.to_owned(), worktree.to_owned()))
            .collect();
        for (repo, worktree) in going {
            let inside = |dir: &str| dir == worktree || dir.starts_with(&format!("{worktree}/"));
            let rows = self.rows_here.iter().map(|(_, row)| row);
            let still_used = rows.chain(&self.agents).chain(&self.reported).any(|agent| {
                agent.host.is_empty()
                    && !(self.is_here(agent) && closing.contains(&agent.pane))
                    && inside(&agent.cwd)
            });
            if still_used {
                continue;
            }
            let command = scan::worktree_gone_command(&repo, &worktree);
            let words: Vec<&str> = command.iter().map(String::as_str).collect();
            run_command(
                &words,
                BTreeMap::from([(
                    scan::CONTEXT_KEY.to_owned(),
                    scan::CONTEXT_WORKTREE_GONE.to_owned(),
                )]),
            );
        }
    }

    /// Takes a request from the agent API, if this instance keeps the rows:
    /// the same one a CLI pipe of the sidebar's own reaches. It is heard once
    /// per attached client, so the instances race for it (`api::claim_command`)
    /// and only the winner acts.
    fn claim(&mut self, call: Call) {
        let keeps_rows = self.config.remote || (self.manages_rows() && !self.floating);
        if !keeps_rows {
            return;
        }
        let command = api::claim_command(&call.id);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(
            &words,
            BTreeMap::from([
                (scan::CONTEXT_KEY.to_owned(), api::CONTEXT_CLAIM.to_owned()),
                (api::CONTEXT_ID.to_owned(), call.id.clone()),
            ]),
        );
        self.calls.insert(call.id.clone(), call);
    }

    /// Does what a claimed request asks and answers it, unless git has to make
    /// a worktree first: then `worktree_answered` does.
    fn act_on(&mut self, call: Call) -> bool {
        let request = match &call.request {
            Ok(request) => request.clone(),
            Err(why) => {
                self.write_answer(&call.id, &api::error(why));
                return false;
            }
        };
        if !self.config.solo && request != Request::List {
            let why = "this sidebar's layout does not group panes (solo is off)";
            self.write_answer(&call.id, &api::error(why));
            return false;
        }
        let answer = match request {
            Request::List => api::listing(&self.group_views()),
            Request::NewGroup {
                cwd,
                run,
                worktree,
                show,
            } => {
                let cwd = cwd.unwrap_or_else(|| actions::cwd_of(call.caller));
                if worktree {
                    self.worktree_at(&cwd, Some(&call.id));
                    self.calls.insert(call.id.clone(), call);
                    return false;
                }
                self.new_group(&cwd, run.as_deref(), show)
            }
            Request::AddPane {
                group,
                cwd,
                run,
                show,
            } => self.add_pane(call.caller, group, cwd, run.as_deref(), show),
            Request::Show { pane } => {
                if self.groups.group_of(pane).is_some() {
                    self.show_and_follow(pane);
                    api::ok()
                } else {
                    api::error(&format!("no pane {pane} in this session"))
                }
            }
            Request::Close { pane } => self.close_for_agent(pane),
        };
        self.write_answer(&call.id, &answer);
        true
    }

    fn write_answer(&self, id: &str, answer: &str) {
        let command = api::answer_command(id, answer);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(
            &words,
            BTreeMap::from([(scan::CONTEXT_KEY.to_owned(), api::CONTEXT_ANSWER.to_owned())]),
        );
    }

    /// A group like the ones `n` opens - the layout's template, its first pane
    /// running `run` if given - but parked unless `show`: an agent opening a
    /// group does not get to take the screen from whoever is looking at it.
    fn new_group(&mut self, cwd: &str, run: Option<&str>, show: bool) -> String {
        let mut template = self.config.group.clone();
        if let Some(run) = run {
            match template.first_mut() {
                Some(first) => *first = run.to_owned(),
                None => template.push(run.to_owned()),
            }
        }
        let Some(head) = self.park_group(cwd, &template) else {
            return api::error("Zellij opened no pane");
        };
        self.opened_by_agents
            .extend(self.groups.members_of(head).iter().copied());
        if show {
            self.show_and_follow(head);
        }
        api::opened(head, head)
    }

    /// A group opened parked, from a template: nothing flashes on screen and
    /// focus stays where it was.
    fn park_group(&mut self, cwd: &str, template: &[String]) -> Option<u32> {
        let run = template
            .first()
            .map(String::as_str)
            .filter(|c| !c.is_empty());
        let head = actions::open_background(run, cwd)?;
        self.groups.start(head);
        self.park_companions(head, cwd, template);
        Some(head)
    }

    /// The rest of a template's panes, parked in the group `head` leads.
    fn park_companions(&mut self, head: u32, cwd: &str, template: &[String]) {
        for run in template.iter().skip(1) {
            let run = Some(run.as_str()).filter(|c| !c.is_empty());
            if let Some(pane) = actions::open_background(run, cwd) {
                self.groups.add_parked(head, pane);
            }
        }
    }

    /// Puts a pane on screen for an agent, and the cursor on its row: the next
    /// key should go where the user is now looking, as after `n`.
    fn show_and_follow(&mut self, pane: u32) {
        self.show_pane(pane);
        let row = self.groups.group_of(pane).map_or(pane, Group::primary);
        self.selected = Some(Selection::Row {
            session: self.current_session.clone(),
            pane: row,
        });
    }

    /// One more pane in a group: the caller's own unless it names another.
    fn add_pane(
        &mut self,
        caller: Option<u32>,
        group: Option<u32>,
        cwd: Option<String>,
        run: Option<&str>,
        show: bool,
    ) -> String {
        let head = match group {
            Some(group) => match self.groups.group_of(group) {
                Some(found) => found.primary(),
                None => return api::error(&format!("no group {group} in this session")),
            },
            None => match caller.and_then(|caller| self.groups.group_of(caller)) {
                Some(found) => found.primary(),
                None => return api::error("not called from a pane in a group: name one"),
            },
        };
        // Where the caller is when it is adding to its own group; where the
        // group is otherwise.
        let cwd = cwd
            .unwrap_or_else(|| actions::cwd_of(if group.is_some() { Some(head) } else { caller }));
        let Some(pane) = actions::open_background(run, &cwd) else {
            return api::error("Zellij opened no pane");
        };
        self.groups.add_parked(head, pane);
        self.opened_by_agents.insert(pane);
        if show {
            self.show_and_follow(pane);
        }
        api::opened(pane, head)
    }

    /// Closes a pane for an agent, the way `d` would - but only one an agent
    /// opened: whatever the user opened is theirs to close.
    fn close_for_agent(&mut self, pane: u32) -> String {
        if !self.opened_by_agents.contains(&pane) {
            return api::error(&format!(
                "pane {pane} was not opened by an agent: only the user closes it"
            ));
        }
        // The last pane of its group goes as the group does, so the screen
        // moves on to the next row rather than going empty.
        let alone = self.groups.members_of(pane).len() <= 1;
        let target = Agent {
            session: self.current_session.clone(),
            pane,
            kind: if alone {
                Kind::Row
            } else {
                Kind::Pane { last: false }
            },
            ..Agent::default()
        };
        self.delete(&target);
        self.opened_by_agents.remove(&pane);
        api::ok()
    }

    /// This session's groups as `agenttij list` reports them.
    fn group_views(&self) -> Vec<api::GroupView> {
        let on_screen = self.row_in(self.slot());
        self.rows_here
            .iter()
            .map(|(project, row)| {
                let members = self.groups.members_of(row.pane);
                api::GroupView {
                    project: project.clone(),
                    group: row.pane,
                    status: api::status_word(row.status),
                    cwd: row.cwd.clone(),
                    panes: if members.is_empty() {
                        vec![row.pane]
                    } else {
                        members.to_vec()
                    },
                    current: self.groups.current_of(row.pane).unwrap_or(row.pane),
                    on_screen: on_screen == Some(row.pane),
                }
            })
            .collect()
    }

    fn say(&mut self, text: &str) {
        self.said = Some((text.to_owned(), 5));
    }

    /// The row whose pane holds the slot, by its primary.
    fn row_in(&self, slot: Option<u32>) -> Option<u32> {
        slot.and_then(|visible| self.groups.group_of(visible))
            .map(|group| group.primary())
    }

    /// Flips to the row we were on before this one.
    fn go_back(&mut self) {
        let Some(previous) = self.previous_row else {
            return;
        };
        if self.groups.group_of(previous).is_some() {
            self.switch_to_row(previous);
        }
    }

    /// Shows a row: its current member takes the slot, and the row we left
    /// becomes the one `b` flips back to.
    fn switch_to_row(&mut self, primary: u32) {
        let slot = self.slot();
        if let Some(leaving) = self.row_in(slot).filter(|leaving| *leaving != primary) {
            self.previous_row = Some(leaving);
        }

        let target = self.groups.current_of(primary).unwrap_or(primary);
        self.groups.show(target);
        self.selected = Some(Selection::Row {
            session: self.current_session.clone(),
            pane: primary,
        });
        actions::show_in_slot(target, slot);
        self.took_slot(target);
    }

    /// Moves what the cursor is on into the row on screen.
    ///
    /// A whole row joins as a whole row: its panes keep their order and its
    /// primary stops being one. Anchored on what is on screen for the same
    /// reason `a` is - that is the row you are working in.
    fn join_to_row(&mut self) {
        let Some(agent) = self.selected_agent().cloned() else {
            return;
        };
        let Some(slot) = self.slot() else { return };
        // Another machine's rows are arranged over there, and a project is not a
        // row.
        if !agent.host.is_empty() || matches!(agent.kind, Kind::Project { .. }) {
            return;
        }

        let moving: Vec<u32> = match agent.kind {
            Kind::Row => self.groups.members_of(agent.pane).to_vec(),
            _ => vec![agent.pane],
        };
        if moving.contains(&slot) {
            return;
        }
        for pane in moving {
            self.groups.join(pane, slot);
        }

        // The cursor follows the row it joined, which is the one on screen.
        if let Some(primary) = self.groups.group_of(slot).map(|group| group.primary()) {
            self.selected = Some(Selection::Row {
                session: self.current_session.clone(),
                pane: primary,
            });
        }
        self.rebuild();
    }

    /// Shows the next pane in the row currently on screen.
    fn cycle(&mut self) {
        self.walk(Groups::next_after);
    }

    /// And the one before it: on a row of five, forwards and backwards together
    /// put every pane two presses away instead of four.
    fn cycle_back(&mut self) {
        self.walk(Groups::before);
    }

    /// Flips between the two panes of the row you have been alternating — the
    /// agent and the editor beside it, whatever else the row holds.
    fn flip_pane(&mut self) {
        self.walk(Groups::flip_of);
    }

    /// Shows the `index`-th pane of the row on screen, counting from 1 — the
    /// number its frame already shows as `2/5`.
    fn show_index(&mut self, index: usize) {
        self.walk(|groups, visible| groups.member_at(visible, index));
    }

    /// The shared half of cycling, flipping and jumping to a number: work out
    /// which member of the row on screen to show, then show it.
    fn walk(&mut self, pick: impl Fn(&Groups, u32) -> Option<u32>) {
        // A key that does nothing leaves nothing on screen to say why, so it is
        // said in Zellij's log, which the harness keeps from a failed session.
        let Some(visible) = self.slot() else {
            eprintln!("walk: no pane on screen to walk from");
            return;
        };
        let picked = pick(&self.groups, visible);
        let Some(target) = picked
            .filter(|target| *target != visible)
            // A member the pane list has never had is a pane that was asked for
            // and never made. Showing it does nothing while parking what is on
            // screen does happen, which empties the workspace - so cycling onto
            // one is a no-op until reconcile gives up on it.
            .filter(|target| self.is_live(*target))
        else {
            eprintln!(
                "walk: stayed on {visible}: picked {picked:?}, showing {:?}, row {:?}",
                self.showing,
                self.groups.group_of(visible).map(|group| &group.members)
            );
            return;
        };

        self.groups.show(target);
        actions::show_in_slot(target, Some(visible));
        self.took_slot(target);
    }

    /// Opens a pane in the row that is on screen, parking what was there.
    ///
    /// Anchored on what is on screen rather than where the cursor is, because
    /// the same action is a keybind away while an *agent* has focus and there is
    /// no cursor involved then. It also keeps the two consistent: the pane you
    /// get always belongs to the row you were looking at.
    fn add_to_row(&mut self) {
        // The pane that has focus wins over the pane list: a screen split by
        // Zellij's own `Alt n` has two terminals on it, and the list names
        // whichever comes first, so the pane you got joined a row you were not
        // in while sitting beside the one you were.
        let focused = match get_focused_pane_info() {
            Ok((_, PaneId::Terminal(pane))) => Some(pane),
            _ => None,
        };
        let Some(visible) = focused.or_else(|| self.slot()) else {
            self.new_row();
            return;
        };

        // Looking at another machine's session: the pane belongs over there, in
        // it — a pane here would be a second connection pretending to be part of
        // that workspace. Zellij's own CLI opens it, so anyone attached sees it.
        if let Some((host, session)) = self.attached.get(&visible).cloned() {
            let cwd = self.remote_cwd(&host, &session);
            actions::add_remote_pane(&host, &session, cwd.as_deref());
            return;
        }
        // Which row the pane joins and which pane it parks are two questions.
        // While the last add is still missing its pane, the row is that add's
        // row and the pane on screen is the pane whose id never came - so a
        // second press keeps filling the same row instead of anchoring a new
        // one on a pane nobody has heard of.
        let beside = self.orphan.map(|(row, _)| row).unwrap_or(visible);

        // One plain pane, deliberately: `a` means "one more", and the template
        // describes a whole row rather than the next pane of one.
        let (opened, _) = actions::open_row(Some(visible), self.config.solo, &[], None);
        match opened {
            Some(opened) => {
                self.groups.add(beside, opened);
                self.took_slot(opened);
            }
            // Zellij opened a pane and did not say which: the action outran its
            // one-second timeout. We do not know what is on screen any more
            // either, so the list gets to say, and the pane joins this row when
            // it turns up in one.
            None => {
                self.showing = None;
                self.orphan = Some((beside, 3));
            }
        }
    }

    /// The panes a row on another machine holds, as that machine published them.
    fn remote_members(&self, host: &str, session: &str, primary: u32) -> Vec<scan::Member> {
        self.remote_rows
            .get(host)
            .map(|(_, members)| members)
            .into_iter()
            .flatten()
            .filter(|member| member.session == session && member.primary == primary)
            .cloned()
            .collect()
    }

    /// What a row on another machine says about itself: how many panes it holds,
    /// so it draws as a row rather than as a lone pane.
    fn remote_row(&self, host: &str, session: &str, primary: u32) -> Option<scan::Row> {
        self.remote_rows
            .get(host)?
            .0
            .iter()
            .find(|row| row.session == session && row.primary == primary)
            .cloned()
    }

    /// Where an agent on that machine is working, so a pane opened there starts
    /// in the same place rather than in whatever `$HOME` it logs into.
    fn remote_cwd(&self, host: &str, session: &str) -> Option<String> {
        self.remote
            .get(host)?
            .iter()
            .find(|agent| agent.session == session && !agent.cwd.is_empty())
            .map(|agent| agent.cwd.clone())
    }

    /// Gives the row the session started with the companions every later row
    /// gets, once, on the first pane list that arrives.
    ///
    /// Guarded twice. `filled` keeps a pane list generated *before* the
    /// companions were opened from asking for them a second time, and the count
    /// keeps a reloaded plugin — which starts with `filled` false and a session
    /// already holding the whole row — from doubling it. Both matter: the
    /// manifest carries suppressed panes, so a filled row never reads as one.
    fn fill_first_row(&mut self, here: &[u32]) {
        // Not before restoring has decided: a pane Zellij resurrected is owed its
        // own group's companions, in its own directory, and filling it from the
        // layout first opened them wherever the plugin started.
        if self.filled
            || !self.groups_restored
            || !self.manages_rows()
            || self.config.group.len() < 2
            || here.len() != 1
        {
            return;
        }
        self.filled = true;

        let head = here[0];
        for companion in actions::fill_row(head, &self.config.group) {
            self.groups.add(head, companion);
        }
        self.groups.show(head);
        self.took_slot(head);
    }

    /// A pane of its own: reconciliation turns anything ungrouped into a row.
    /// With a `group` template in the layout it is a whole row — the same one
    /// you would have built by hand with `a`, without building it.
    fn new_row(&mut self) {
        self.start_row(None);
    }

    /// The same row, in a directory you picked rather than the one on screen.
    /// Whether that directory *is* the project is not decided here: the head
    /// pane starts there, and the same resolver the hook uses (`.agenttij`, then
    /// the git root) files the row where the rest of that repository already is.
    fn start_row(&mut self, at: Option<&str>) {
        let template = self.config.group.clone();
        self.build_row(at, &template);
    }

    /// A row from a template that is not the layout's — what restoring a
    /// workspace opens, where each row remembers its own panes.
    fn build_row(&mut self, at: Option<&str>, template: &[String]) {
        let slot = self.slot();
        let leaving = self.row_in(slot);
        let (head, parked) = actions::open_row(slot, self.config.solo, template, at);
        let Some(pane) = head else {
            return;
        };
        // The row you left is the one `b` flips back to, as with any other way
        // of changing rows.
        self.previous_row = leaving.or(self.previous_row);

        // A companion whose id never came back is the same story as an add's:
        // Zellij opened the pane and let the action time out. It is alive, in no
        // row, and not even parked - the hide needs the id too - so it joins
        // this row when the next list names it.
        if parked.len() + 1 < template.len() {
            self.orphan = Some((pane, 3));
        }
        for companion in parked {
            self.groups.add(pane, companion);
        }
        // `add` leaves the last companion as the member on screen and that one is
        // parked; what you are looking at is the head.
        self.groups.show(pane);
        self.took_slot(pane);

        // Follow it. Otherwise the cursor stays on the row you left while the
        // screen shows the one you just made, and the next key goes somewhere
        // you are not looking — which is what `Alt g` felt like.
        self.selected = Some(Selection::Row {
            session: self.current_session.clone(),
            pane,
        });
    }

    /// Asks what Zellij remembers about the sessions it can resurrect. Only the
    /// palette offers those, so only it pays for the grep.
    fn ask_for_past(&mut self) {
        let command = scan::past_command();
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(
            &words,
            BTreeMap::from([(scan::CONTEXT_KEY.to_owned(), scan::CONTEXT_PAST.to_owned())]),
        );
    }

    /// Asks where you have been. Its answer carries the home directory too,
    /// because a plugin's command does not inherit `$HOME`.
    fn ask_for_dirs(&mut self) {
        if self.dirs_asked >= 3 {
            return;
        }
        self.dirs_asked += 1;

        let command = scan::dirs_command();
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        run_command(
            &words,
            BTreeMap::from([(scan::CONTEXT_KEY.to_owned(), scan::CONTEXT_DIRS.to_owned())]),
        );
    }

    /// Fills the palette with whichever list it is: everywhere you could go, or
    /// everywhere you could start.
    fn refresh_palette(&mut self) {
        if self.config.dirs {
            let entries =
                agenttij_core::jump::directories(&self.frecent, &self.reported, &self.home);
            self.palette.refresh(entries);
            return;
        }

        // Panes nothing reports on are places you go to as much as agents
        // are — a shell you left `cd`ed somewhere is exactly the thing you
        // cannot otherwise find.
        let mut everything = self.reported.clone();
        for agents in self.remote.values() {
            everything.extend(agents.iter().cloned());
        }
        everything.extend(panes::list_panes(
            &self.panes,
            &everything,
            &self.current_session,
        ));
        // A dead session carries the projects its rows were in, from the snapshot
        // it left behind — the only thing that makes `quadratic-donkey` tell you
        // anything a week later.
        let mut dead: Vec<agenttij_core::jump::Dead> = self
            .dead_sessions
            .iter()
            .map(|(name, since)| {
                let past = self.past.iter().find(|past| past.session == *name);
                // Our own snapshot knows the most, Zellij's layout knows about
                // every session that ever existed. Whichever answers.
                let projects = self
                    .arrangement
                    .workspaces
                    .iter()
                    .find(|snapshot| snapshot.session == *name)
                    .map(projects_of)
                    .filter(|projects| !projects.is_empty())
                    .or_else(|| past.map(|past| past.projects.clone()))
                    .unwrap_or_default();
                // How long since it was last *used*, not since it was made:
                // Zellij dates a dead session by its layout file's creation
                // time, so one created three weeks ago and worked in until
                // yesterday reads as three weeks old. The layout's mtime is the
                // last time it did anything.
                let seen_at = past.map(|past| past.seen_at).unwrap_or_default();
                let age = match seen_at {
                    0 => agenttij_core::format::span(*since),
                    seen_at => agenttij_core::format::age(self.now, seen_at),
                };
                agenttij_core::jump::Dead {
                    name: name.clone(),
                    projects,
                    age,
                    ours: past.is_some_and(|past| past.ours),
                }
            })
            .collect();
        // Yours first, then the most recently used: eighty animals in the order
        // Zellij happens to list them is not a list anybody can read. Newest by
        // when the session was last doing something (its layout's mtime), and
        // only failing that by Zellij's own count, which is from when the
        // session was created.
        let seen: BTreeMap<&str, u64> = self
            .past
            .iter()
            .map(|past| (past.session.as_str(), past.seen_at))
            .collect();
        let created: BTreeMap<&String, u64> =
            self.dead_sessions.iter().map(|(n, s)| (n, *s)).collect();
        dead.sort_by_key(|dead| {
            (
                !dead.ours,
                std::cmp::Reverse(seen.get(dead.name.as_str()).copied().unwrap_or_default()),
                created.get(&dead.name).copied().unwrap_or(u64::MAX),
            )
        });
        let mut entries = agenttij_core::jump::entries(
            &everything,
            &self.live_sessions,
            &dead,
            &self.current_session,
        );
        // Last, because a workspace is the thing you want when nothing else in
        // the list is there any more.
        // What is *not* offered is the live record of a session that is still
        // running as described: restoring that is a no-op. Everything else is
        // fair game — a session from before a restart, and just as importantly a
        // session that ended this morning without one, which is the case that
        // does not need a reboot to matter.
        let mut snapshots: Vec<&order::Snapshot> = self
            .arrangement
            .workspaces
            .iter()
            .filter(|snapshot| {
                // Not the record this session is keeping right now - restoring
                // that is a no-op - but everything else, including an earlier run
                // of this same session, which is what a resurrection leaves
                // behind.
                let live_elsewhere = self.live_sessions.contains(&snapshot.session)
                    && snapshot.session != self.current_session;
                Some(snapshot.stamp) != self.snapshot_at
                    && (snapshot.boot != self.run.boot || !live_elsewhere)
            })
            .collect();
        // Newest first here too. Ours are written in that order, but the file
        // holds other sessions' snapshots as well and they arrive in whatever
        // order the `cat` found them.
        snapshots.sort_by_key(|snapshot| std::cmp::Reverse(snapshot.stamp));
        let remembered: Vec<agenttij_core::jump::Remembered> = snapshots
            .into_iter()
            .map(|snapshot| agenttij_core::jump::Remembered {
                session: snapshot.session.clone(),
                projects: projects_of(snapshot),
                rows: snapshot.rows.len(),
                age: agenttij_core::format::age(self.now, snapshot.stamp),
                stamp: snapshot.stamp,
            })
            .collect();
        entries.extend(agenttij_core::jump::workspaces(&remembered));
        self.palette.refresh(entries);
    }

    fn cursor(&self) -> usize {
        self.selected
            .as_ref()
            .and_then(|selection| self.find(selection))
            .unwrap_or(0)
    }

    fn selected_agent(&self) -> Option<&Agent> {
        self.agents.get(self.cursor())
    }

    fn find(&self, selection: &Selection) -> Option<usize> {
        self.agents
            .iter()
            .position(|agent| Selection::of(agent) == *selection)
    }

    /// The rows a project holds, whether or not it is folded open.
    /// Whether an agent is in this session on this machine: a session on
    /// another one may have the same name, and its pane ids mean nothing here.
    fn is_here(&self, agent: &Agent) -> bool {
        agent.host.is_empty() && agent.session == self.current_session
    }

    fn rows_of(&self, project: &str) -> Vec<u32> {
        self.projects.get(project).cloned().unwrap_or_default()
    }

    fn notice(&self) -> Option<&str> {
        if let Some((text, _)) = &self.said {
            return Some(text);
        }
        match self.permissions {
            Permissions::Pending => Some("waiting for permissions"),
            Permissions::Denied => Some("permissions denied"),
            // "no agents" would be a lie while a filter is on.
            Permissions::Granted if self.only_blocked && self.agents.is_empty() => {
                Some("nothing needs you")
            }
            Permissions::Granted => None,
        }
    }
}
