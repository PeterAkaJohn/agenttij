//! Keeping the list in the order you put it in.
//!
//! The sidebar sorts by attention, which is right until you have an opinion.
//! Once you move something, that opinion wins for everything you have moved and
//! the sort keeps arranging the rest — so a project you dragged to the top stays
//! at the top, and an agent that appears later still lands somewhere sensible
//! instead of at a position nobody chose.

use std::collections::{BTreeMap, BTreeSet};

/// One remembered project, one remembered row inside one, and one project you
/// left folded.
const PROJECT: &str = "p";
const ROW: &str = "r";
const FOLDED: &str = "f";
const NAMED: &str = "n";
const HOST: &str = "h";
/// One row's panes, so a reload does not cost you the grouping.
const GROUP: &str = "g";
/// Which Zellij server the file was written from.
const BOOT: &str = "b";
/// A name this session used to have. Panes keep the one they were born with, so
/// a renamed session has agents reporting under both.
const ALIAS: &str = "a";
/// One row as something a *restart* cannot invalidate: where it worked and what
/// ran in it, rather than which pane ids it happened to have.
const WORK: &str = "w";

/// How you left the sidebar: what order things were in, and what was folded away.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arrangement {
    /// Projects in the order you put them in.
    pub projects: Vec<String>,
    /// Each project's rows in the order you put them in, by project root.
    pub rows: BTreeMap<String, Vec<(String, u32)>>,
    /// Projects folded down to their header line, by project root.
    pub folded: BTreeSet<String>,
    /// What you called a project, by the git root it was called that from. Two
    /// roots under one name are one project — which is how a front end and a
    /// back end in separate repositories become the thing you actually work on.
    pub names: BTreeMap<String, String>,
    /// The server each session's file was last written from. The `groups` below
    /// are pane ids, which only mean anything to the server that handed them
    /// out: a sidebar in another one throws them away rather than grouping
    /// strangers, and rebuilds the session from its `workspaces` instead.
    pub runs: BTreeMap<String, Run>,
    /// Which panes make up each row, by the session they live in.
    ///
    /// A reload builds a `Groups` from nothing, and every pane then becomes a row
    /// of its own — the panes are fine, the *arrangement* of them is gone. Pane
    /// ids survive a reload, so writing the rows down is enough to put them back.
    /// Per session for the same reason hosts are: a pane id only means something
    /// alongside the session holding it.
    pub groups: BTreeMap<String, Vec<Vec<u32>>>,
    /// The names a session had before, by its name now.
    ///
    /// A pane's `ZELLIJ_SESSION_NAME` is fixed when it spawns, so every agent
    /// already running keeps writing state under the old name after a rename.
    /// Without this they would look like agents of a session that no longer
    /// exists, which is a thing the sidebar drops.
    pub aliases: BTreeMap<String, Vec<String>>,
    /// What each session was working on, durably: per row, the directory it was
    /// in and the programs its panes ran, in order.
    ///
    /// The `groups` above are pane ids, which mean nothing once a machine has
    /// been restarted — Zellij hands out new ones. This is the same rows written
    /// as something that can be *rebuilt*: open a row there, run those, park the
    /// rest. A program's arguments are not kept, because a pane only reports the
    /// program it is running.
    ///
    /// Stamped with the boot it was written in, because a session's own sidebar
    /// keeps its entry up to date — and after a restart, "up to date" is one row
    /// where there used to be four. The snapshot to restore is the one from
    /// *before*, so the two must not be the same record.
    pub workspaces: Vec<Snapshot>,
    /// Machines to watch, by the session they were added in.
    ///
    /// Per session, not per machine: which boxes you care about is part of what
    /// you are working on, and a session you open tomorrow for something else
    /// should not inherit them. A layout that names hosts is the other kind of
    /// answer — those are watched everywhere it is used.
    pub hosts: BTreeMap<String, Vec<String>>,
}

impl Arrangement {
    /// Takes the half every sidebar shares from `other`, as the file has it now.
    /// A session's own half stays.
    pub fn share(&mut self, other: Arrangement) {
        self.projects = other.projects;
        self.rows = other.rows;
        self.folded = other.folded;
        self.names = other.names;
    }
}

/// One run of a Zellij server: the machine's boot and the server's pid.
///
/// The boot alone was what decided this, and a session killed and resurrected
/// inside one boot came back to pane ids that meant nothing - and to a sidebar
/// that took itself for a reload, so nothing rebuilt the groups it had lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub boot: String,
    pub server: String,
}

impl Run {
    /// What `scan::boot_command` printed: the boot id, then the server's pid.
    pub fn read(text: &str) -> Self {
        let mut lines = text.lines().map(str::trim);
        Self {
            boot: lines.next().unwrap_or_default().to_owned(),
            server: lines.next().unwrap_or_default().to_owned(),
        }
    }

    /// Whether `now` is the server this was written from. A record from before
    /// the pid was kept is taken at its boot's word, as it always was.
    pub fn is(&self, now: &Run) -> bool {
        self.boot == now.boot && (self.server.is_empty() || self.server == now.server)
    }
}

/// One session's rows, as they were during one boot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The boot it was written in. Empty means "no idea", which counts as now.
    pub boot: String,
    pub session: String,
    /// When it was last written, for keeping the newest few and dropping the rest
    /// — boot ids cannot be put in order, and a machine restarts a lot.
    pub stamp: u64,
    pub rows: Vec<Workspace>,
}

/// One row of a remembered workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Workspace {
    /// Where the row worked. The head opens here and the rest follow it.
    pub cwd: String,
    /// What ran in each pane, in the order they sat in the row. An empty entry is
    /// a plain shell, the same as in a layout's `group`.
    pub panes: Vec<String>,
}

/// What bringing a snapshot back takes: the panes already here that stand in for
/// one of its rows, and the rows that have to be built.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Restore {
    pub stand_ins: Vec<(u32, Workspace)>,
    pub build: Vec<Workspace>,
}

/// Matches a snapshot's rows against what the session already has.
///
/// `here` holds the rows already open by the directory each works in, counted
/// per row: three rows on one project is the ordinary shape of working on it,
/// and "that directory is open" once skipped all three. `strangers` are rows
/// nothing can place - a command pane Zellij resurrected has no directory until
/// it is started - with the name their title gives, where the sidebar wrote it.
/// `queued` counts the rows already waiting to be built, which a second ask
/// arriving between two of them would otherwise queue again. `commands` is what
/// each of those panes was started running, where Zellij says.
///
/// A named stranger stands in only for a row that name fits: the one pane a
/// session comes back with is whichever group was on screen, and taking it for
/// the first row gave it that row's directory and companions, then built its own
/// row again beside it.
pub fn restore(
    rows: Vec<Workspace>,
    mut here: BTreeMap<String, Vec<u32>>,
    mut strangers: Vec<(u32, Option<String>)>,
    mut queued: BTreeMap<String, usize>,
    names: &BTreeMap<String, String>,
    commands: &BTreeMap<u32, String>,
) -> Restore {
    let mut out = Restore::default();
    // A pane brought back running a row's own command is that row, whatever its
    // title and directory say: two rows on one project share both, and the
    // conversation an agent resumes is one row's alone. A command two rows
    // share, a template's, names neither.
    let heads: Vec<String> = rows
        .iter()
        .filter_map(|row| row.panes.first().cloned())
        .collect();
    let mut rest = Vec::new();
    for row in rows {
        let head = row
            .panes
            .first()
            .filter(|head| !head.is_empty())
            .filter(|head| heads.iter().filter(|other| other == head).count() == 1);
        let mine = commands
            .iter()
            .filter(|(pane, _)| !out.stand_ins.iter().any(|(taken, _)| taken == *pane))
            .find(|(_, command)| Some(*command) == head)
            .map(|(pane, _)| *pane);
        match mine {
            Some(pane) => {
                for primaries in here.values_mut() {
                    primaries.retain(|primary| *primary != pane);
                }
                strangers.retain(|(stranger, _)| *stranger != pane);
                out.stand_ins.push((pane, row));
            }
            None => rest.push(row),
        }
    }
    let mut left = Vec::new();
    for row in rest {
        if let Some(waiting) = queued.get_mut(&row.cwd).filter(|waiting| **waiting > 0) {
            *waiting -= 1;
            continue;
        }
        if let Some(primary) = here.get_mut(&row.cwd).and_then(Vec::pop) {
            out.stand_ins.push((primary, row));
            continue;
        }
        let named = strangers.iter().position(|(_, name)| {
            name.as_deref()
                .is_some_and(|name| crate::project::could_be(&row.cwd, name, names))
        });
        match named {
            Some(at) => out.stand_ins.push((strangers.remove(at).0, row)),
            None => left.push(row),
        }
    }
    for row in left {
        match strangers.iter().position(|(_, name)| name.is_none()) {
            Some(at) => out.stand_ins.push((strangers.remove(at).0, row)),
            None => out.build.push(row),
        }
    }
    out
}

/// The order, as a file.
///
/// Line based and tab separated like the state files, for the same reason: it is
/// read by `cat` and written by `printf`, and anything that cannot be read is
/// skipped rather than throwing the rest away.
/// What every sidebar shares: the order of projects, their names, what is folded.
///
/// Split from [`encode_session`] because this file is rewritten whole by whoever
/// saves last. That is right for an opinion about project order — there is one
/// list and the last word wins — and wrong for a record *belonging* to a session,
/// which another session would erase by saving its own view a second later.
/// Measured: three sidebars up, and a session's rows never survived to the file.
pub fn encode(arrangement: &Arrangement) -> String {
    let mut out = String::new();
    for project in &arrangement.projects {
        out.push_str(&format!("{PROJECT}\t{project}\n"));
    }
    for (project, rows) in &arrangement.rows {
        for (session, pane) in rows {
            out.push_str(&format!("{ROW}\t{project}\t{session}\t{pane}\n"));
        }
    }
    for project in &arrangement.folded {
        out.push_str(&format!("{FOLDED}\t{project}\n"));
    }
    for (root, name) in &arrangement.names {
        out.push_str(&format!("{NAMED}\t{root}\t{name}\n"));
    }
    out
}

/// What belongs to one session: the server its pane ids came from, its rows
/// both ways, and the machines it watches. Its own file, so no other sidebar can
/// write over it.
pub fn encode_session(arrangement: &Arrangement, session: &str) -> String {
    let mut out = String::new();
    // The boot stays first, where a sidebar from before the pid reads it.
    if let Some(run) = arrangement.runs.get(session) {
        out.push_str(&format!(
            "{BOOT}\t{}\t{session}\t{}\n",
            run.boot, run.server
        ));
    }
    if let Some(rows) = arrangement.groups.get(session) {
        for members in rows.iter().filter(|members| members.len() > 1) {
            let members: Vec<String> = members.iter().map(u32::to_string).collect();
            out.push_str(&format!("{GROUP}\t{session}\t{}\n", members.join(",")));
        }
    }
    for snapshot in arrangement
        .workspaces
        .iter()
        .filter(|snapshot| snapshot.session == session)
    {
        for row in snapshot.rows.iter().filter(|row| !row.cwd.is_empty()) {
            out.push_str(&format!(
                "{WORK}\t{}\t{}\t{}\t{}\t{}\n",
                snapshot.boot,
                snapshot.stamp,
                snapshot.session,
                row.cwd,
                row.panes.join("\t")
            ));
        }
    }
    if let Some(names) = arrangement.aliases.get(session) {
        for was in names {
            out.push_str(&format!("{ALIAS}\t{session}\t{was}\n"));
        }
    }
    if let Some(hosts) = arrangement.hosts.get(session) {
        for host in hosts {
            out.push_str(&format!("{HOST}\t{session}\t{host}\n"));
        }
    }
    out
}

/// Reads back what [`encode`] wrote. A line that makes no sense is dropped: a
/// half-written file should cost you an arrangement, not a working sidebar.
pub fn decode(text: &str) -> Arrangement {
    let mut out = Arrangement::default();
    // A `b` line from before it named its session. It came first in that
    // session's file, so it belongs to the session the next line names - read
    // as one for the whole machine, the last file's boot decided for every
    // session, and a reload dropped the groups of any other.
    let mut unnamed: Option<String> = None;
    let claim = |out: &mut Arrangement, unnamed: &mut Option<String>, session: &str| {
        if let Some(boot) = unnamed.take().filter(|_| !session.is_empty()) {
            out.runs.entry(session.to_owned()).or_insert(Run {
                boot,
                server: String::new(),
            });
        }
    };

    for line in text.lines() {
        let mut fields = line.split('\t');
        let kind = fields.next();
        match kind {
            Some(PROJECT) | Some(FOLDED) => {
                let Some(project) = fields.next().filter(|project| !project.is_empty()) else {
                    continue;
                };
                if kind == Some(FOLDED) {
                    out.folded.insert(project.to_owned());
                } else {
                    out.projects.push(project.to_owned());
                }
            }
            Some(ALIAS) => {
                let (Some(session), Some(was)) = (fields.next(), fields.next()) else {
                    continue;
                };
                claim(&mut out, &mut unnamed, session);
                if !session.is_empty() && !was.is_empty() && session != was {
                    out.aliases
                        .entry(session.to_owned())
                        .or_default()
                        .push(was.to_owned());
                }
            }
            Some(HOST) => {
                // Three fields since hosts became a session's business; a line
                // from before that named a host and no session, and belongs to
                // nobody now.
                let (Some(session), Some(host)) = (fields.next(), fields.next()) else {
                    continue;
                };
                claim(&mut out, &mut unnamed, session);
                if !session.is_empty() && !host.is_empty() {
                    out.hosts
                        .entry(session.to_owned())
                        .or_default()
                        .push(host.to_owned());
                }
            }
            Some(BOOT) => {
                let boot = fields.next().unwrap_or_default().trim().to_owned();
                match fields.next().filter(|session| !session.is_empty()) {
                    Some(session) => {
                        let server = fields.next().unwrap_or_default().trim().to_owned();
                        out.runs.insert(session.to_owned(), Run { boot, server });
                        unnamed = None;
                    }
                    None => unnamed = Some(boot),
                }
            }
            Some(WORK) => {
                let (Some(boot), Some(stamp), Some(session), Some(cwd)) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                // Every remaining field is a pane. A row with none is a row that
                // cannot be rebuilt, so it is not one.
                let panes: Vec<String> = fields.map(str::to_owned).collect();
                claim(&mut out, &mut unnamed, session);
                if session.is_empty() || !cwd.starts_with('/') || panes.is_empty() {
                    continue;
                }
                let stamp = stamp.trim().parse().unwrap_or_default();
                let row = Workspace {
                    cwd: cwd.to_owned(),
                    panes,
                };
                match out.workspaces.iter_mut().find(|snapshot| {
                    snapshot.boot == boot && snapshot.session == session && snapshot.stamp == stamp
                }) {
                    Some(snapshot) => snapshot.rows.push(row),
                    None => out.workspaces.push(Snapshot {
                        boot: boot.to_owned(),
                        session: session.to_owned(),
                        stamp,
                        rows: vec![row],
                    }),
                }
            }
            Some(GROUP) => {
                let (Some(session), Some(members)) = (fields.next(), fields.next()) else {
                    continue;
                };
                claim(&mut out, &mut unnamed, session);
                // A row of one is not a row; a member that is not a number takes
                // its own line down and nothing else.
                let members: Vec<u32> = members
                    .split(',')
                    .filter_map(|member| member.trim().parse().ok())
                    .collect();
                if !session.is_empty() && members.len() > 1 {
                    out.groups
                        .entry(session.to_owned())
                        .or_default()
                        .push(members);
                }
            }
            Some(NAMED) => {
                let (Some(root), Some(name)) = (fields.next(), fields.next()) else {
                    continue;
                };
                if !root.is_empty() && !name.is_empty() {
                    out.names.insert(root.to_owned(), name.to_owned());
                }
            }
            Some(ROW) => {
                let (Some(project), Some(session), Some(pane)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                if let Ok(pane) = pane.trim().parse() {
                    out.rows
                        .entry(project.to_owned())
                        .or_default()
                        .push((session.to_owned(), pane));
                }
            }
            _ => {}
        }
    }
    out
}

/// Puts `items` in the remembered order, with anything unremembered kept in the
/// order it arrived and placed after.
///
/// Unknown keys in `order` are skipped rather than treated as an error: a row
/// you moved and then closed should not leave a hole, or bring the list back in
/// a different shape when a pane happens to reuse its id.
pub fn arrange<T, K: PartialEq>(items: Vec<T>, order: &[K], key: impl Fn(&T) -> K) -> Vec<T> {
    if order.is_empty() {
        return items;
    }

    let mut left: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(left.len());
    for wanted in order {
        let found = left
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|item| key(item) == *wanted));
        if let Some(slot) = found {
            out.extend(slot.take());
        }
    }
    out.extend(left.into_iter().flatten());
    out
}

/// Moves one entry one place through the remembered order.
///
/// `natural` is what is on screen right now, which is what the person moving
/// something is looking at — so the first move starts from that rather than from
/// an empty memory, and everything keeps its place except the one thing that
/// moved.
pub fn shift<K: Clone + PartialEq>(order: &mut Vec<K>, natural: &[K], key: &K, down: bool) {
    let mut current = arrange(natural.to_vec(), order, K::clone);
    let Some(at) = current.iter().position(|entry| entry == key) else {
        return;
    };

    let to = if down { at + 1 } else { at.wrapping_sub(1) };
    if to >= current.len() {
        // Already at the end it was heading for; nothing to swap with.
        return;
    }
    current.swap(at, to);
    *order = current;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn what_another_session_changed_is_taken_and_ones_own_half_kept() {
        let mut mine = decode("p\t/old\nn\t/src/api\tapi\nh\tmain\tdev1\n");
        let theirs = "p\t/new\nf\tacme\nn\t/src/api\tacme\n";
        mine.share(decode(theirs));
        assert_eq!(encode(&mine), theirs);
        assert_eq!(mine.hosts["main"], ["dev1"]);
    }

    #[test]
    fn an_arrangement_survives_the_round_trip() {
        let arrangement = Arrangement {
            projects: keys(&["/home/pp/api", "/home/pp/dotfiles"]),
            rows: BTreeMap::from([(
                "/home/pp/api".to_owned(),
                vec![("main".to_owned(), 3), ("other".to_owned(), 7)],
            )]),
            folded: BTreeSet::from(["/home/pp/dotfiles".to_owned()]),
            names: BTreeMap::from([
                ("/home/pp/acme-frontend".to_owned(), "acme".to_owned()),
                ("/home/pp/acme-backend".to_owned(), "acme".to_owned()),
            ]),
            hosts: BTreeMap::from([(
                "main".to_owned(),
                vec!["dev1".to_owned(), "build2".to_owned()],
            )]),
            runs: BTreeMap::from([(
                "main".to_owned(),
                Run {
                    boot: "b1".to_owned(),
                    server: "4242".to_owned(),
                },
            )]),
            aliases: BTreeMap::from([("main".to_owned(), vec!["sparkling-duck".to_owned()])]),
            groups: BTreeMap::from([("main".to_owned(), vec![vec![3, 4, 9]])]),
            workspaces: vec![Snapshot {
                boot: "b1".to_owned(),
                session: "main".to_owned(),
                stamp: 1_700_000_000,
                rows: vec![Workspace {
                    cwd: "/home/pp/api".to_owned(),
                    panes: vec!["claude".to_owned(), String::new(), "lazygit".to_owned()],
                }],
            }],
        };

        // The two halves are written to two files and read back as one thing.
        let both = format!(
            "{}{}",
            encode(&arrangement),
            encode_session(&arrangement, "main")
        );
        assert_eq!(decode(&both), arrangement);
        // And what belongs to a session is not in the shared half, which every
        // sidebar overwrites.
        let shared = encode(&arrangement);
        for kind in [GROUP, WORK, HOST, BOOT] {
            assert!(
                !shared.lines().any(|line| line.starts_with(kind)),
                "{kind} belongs to a session"
            );
        }
    }

    /// A reload is the ordinary way to lose a grouping, so the file has to be
    /// the thing that puts it back.
    /// Pane ids do not survive a restart; a directory and what ran in it do.
    #[test]
    fn a_workspace_is_a_directory_and_what_ran_there() {
        let arrangement = decode(
            "w\tb1\t100\tmain\t/home/pp/api\tclaude\t\tlazygit\n\
             w\tb1\t100\tmain\t/home/pp/web\tnvim\n\
             w\tb1\t100\tmain\t/home/pp/nothing\n\
             w\tb1\t100\tmain\trelative\tclaude\n\
             w\tb1\t100\t\t/home/pp/api\tclaude\n\
             w\tb2\t200\tmain\t/home/pp/api\tclaude\n\
             w\tb2\t300\tmain\t/home/pp/web\tclaude\n",
        );

        let first = &arrangement.workspaces[0];
        assert_eq!(
            (first.boot.as_str(), first.session.as_str()),
            ("b1", "main")
        );
        assert_eq!(first.stamp, 100);
        assert_eq!(first.rows.len(), 2, "no panes and no path are not rows");
        assert_eq!(first.rows[0].cwd, "/home/pp/api");
        assert_eq!(first.rows[0].panes, vec!["claude", "", "lazygit"]);
        assert_eq!(first.rows[1].panes, vec!["nvim"]);
        // The same session in another boot is another snapshot, not more rows,
        // and so is another run in the same boot: a session killed and
        // resurrected keeps the run before's snapshot beside its own.
        assert_eq!(arrangement.workspaces.len(), 3);
        assert_eq!(arrangement.workspaces[1].boot, "b2");
        assert_eq!(arrangement.workspaces[2].stamp, 300);
        assert_eq!(arrangement.workspaces[2].rows.len(), 1);
    }

    /// A renamed session has agents reporting under the name they were born with.
    #[test]
    fn a_session_remembers_what_it_was_called() {
        let arrangement = decode("a\tapi\tsparkling-duck\na\tapi\tquiet-lemur\na\tapi\tapi\n");

        assert_eq!(
            arrangement.aliases["api"],
            vec!["sparkling-duck", "quiet-lemur"],
            "its own name is not one of its aliases"
        );
        assert!(encode_session(&arrangement, "api").contains("sparkling-duck"));
    }

    #[test]
    fn each_file_says_which_server_wrote_it() {
        let run = |boot: &str, server: &str| Run {
            boot: boot.to_owned(),
            server: server.to_owned(),
        };
        let both = decode("b\tB1\tmain\t41\ng\tmain\t1,2\nb\tB0\tother\t7\n");
        assert_eq!(both.runs["main"], run("B1", "41"));
        assert_eq!(
            both.runs["other"],
            run("B0", "7"),
            "not the last one for all"
        );

        // From before the pid: the boot alone, belonging to the session its
        // file goes on to name. One naming nobody belongs to nobody.
        let old = decode("b\tB1\ng\tmain\t1,2\nb\tB2\nb\tB3\nw\tB3\t100\tother\t/x\tclaude\n");
        assert_eq!(old.runs["main"], run("B1", ""));
        assert_eq!(old.runs["other"], run("B3", ""));
        assert_eq!(old.runs.len(), 2);
        assert!(decode("g\tmain\t1,2\n").runs.is_empty());

        let now = run("B1", "41");
        assert!(run("B1", "41").is(&now));
        assert!(!run("B1", "40").is(&now), "resurrected inside one boot");
        assert!(!run("B0", "41").is(&now), "rebooted");
        assert!(run("B1", "").is(&now), "an old record, at its boot's word");
        assert_eq!(Run::read("B1\n41\n"), now);
        assert_eq!(Run::read("\n41\n"), run("", "41"), "no boot id to read");
    }

    #[test]
    fn a_snapshot_comes_back_around_what_is_already_here() {
        let row = |cwd: &str| Workspace {
            cwd: cwd.to_owned(),
            panes: vec!["claude".to_owned(), String::new()],
        };
        let rows = vec![
            row("/w/api"),
            row("/w/api"),
            row("/w/web/src"),
            row("/w/docs"),
        ];
        let here = BTreeMap::from([("/w/api".to_owned(), vec![4])]);
        let none = BTreeMap::new();

        // The resurrected pane was the `web` group's: it is that one, wherever
        // the snapshot lists it.
        let back = restore(
            rows.clone(),
            here.clone(),
            vec![(9, Some("web".to_owned()))],
            BTreeMap::new(),
            &none,
            &BTreeMap::new(),
        );
        assert_eq!(
            back.stand_ins,
            vec![(4, row("/w/api")), (9, row("/w/web/src"))]
        );
        assert_eq!(back.build, vec![row("/w/api"), row("/w/docs")]);

        // A title the sidebar never wrote says nothing, so it is anyone's; a
        // name that fits no row is not.
        let back = restore(
            rows.clone(),
            here.clone(),
            vec![(9, None), (8, Some("elsewhere".to_owned()))],
            BTreeMap::new(),
            &none,
            &BTreeMap::new(),
        );
        assert_eq!(back.stand_ins[1], (9, row("/w/api")));
        assert_eq!(back.build, vec![row("/w/web/src"), row("/w/docs")]);

        // What you called a project is a name too.
        let named = BTreeMap::from([("/w/docs".to_owned(), "manual".to_owned())]);
        let back = restore(
            rows.clone(),
            BTreeMap::new(),
            vec![(9, Some("manual".to_owned()))],
            BTreeMap::new(),
            &named,
            &BTreeMap::new(),
        );
        assert_eq!(back.stand_ins, vec![(9, row("/w/docs"))]);

        // Rows already waiting are not queued twice.
        let queued = BTreeMap::from([("/w/api".to_owned(), 2)]);
        let back = restore(
            rows,
            BTreeMap::new(),
            Vec::new(),
            queued,
            &none,
            &BTreeMap::new(),
        );
        assert_eq!(back.build, vec![row("/w/web/src"), row("/w/docs")]);
    }

    #[test]
    fn a_pane_brought_back_running_a_rows_conversation_is_that_row() {
        let row = |head: &str| Workspace {
            cwd: "/w/api".to_owned(),
            panes: vec![head.to_owned(), String::new()],
        };
        let rows = vec![row("claude --resume a"), row("claude --resume b")];
        let none = BTreeMap::new();
        // Two rows on one project share a name, and the pane Zellij brought
        // back was the second's: taking it for the first resumed the second's
        // conversation twice and the first's not at all.
        let commands = BTreeMap::from([(9, "claude --resume b".to_owned())]);
        let back = restore(
            rows.clone(),
            BTreeMap::new(),
            vec![(9, Some("api".to_owned()))],
            BTreeMap::new(),
            &none,
            &commands,
        );
        assert_eq!(back.stand_ins, vec![(9, row("claude --resume b"))]);
        assert_eq!(back.build, vec![row("claude --resume a")]);

        // Started, it has a directory and is placed by it - by its command first.
        let here = BTreeMap::from([("/w/api".to_owned(), vec![9])]);
        let back = restore(rows, here, Vec::new(), BTreeMap::new(), &none, &commands);
        assert_eq!(back.stand_ins, vec![(9, row("claude --resume b"))]);
        assert_eq!(back.build, vec![row("claude --resume a")]);

        // A command two rows share, a template's, names neither: the title does.
        let rows = vec![
            Workspace {
                cwd: "/w/api".to_owned(),
                panes: vec!["claude".to_owned()],
            },
            Workspace {
                cwd: "/w/web".to_owned(),
                panes: vec!["claude".to_owned()],
            },
        ];
        let back = restore(
            rows.clone(),
            BTreeMap::new(),
            vec![(9, Some("web".to_owned()))],
            BTreeMap::new(),
            &none,
            &BTreeMap::from([(9, "claude".to_owned())]),
        );
        assert_eq!(back.stand_ins, vec![(9, rows[1].clone())]);
        assert_eq!(back.build, vec![rows[0].clone()]);
    }

    #[test]
    fn a_rows_panes_are_remembered_per_session() {
        let arrangement = decode("g\tmain\t3,4,9\ng\tother\t1,2\ng\tmain\t5\ng\t\t7,8\n");

        assert_eq!(arrangement.groups["main"], vec![vec![3, 4, 9]]);
        assert_eq!(arrangement.groups["other"], vec![vec![1, 2]]);
        assert_eq!(
            arrangement.groups.len(),
            2,
            "a row of one is not a row, and a row with no session is nobody's"
        );
        // A row of one is not written either, so it cannot come back as one.
        let mut only_singletons = Arrangement::default();
        only_singletons
            .groups
            .insert("main".to_owned(), vec![vec![3]]);
        assert_eq!(encode(&only_singletons), "");
    }

    #[test]
    fn a_host_belongs_to_the_session_it_was_added_in() {
        let arrangement = decode("h\tmain\tdev1\nh\tmain\tbuild2\nh\tother\tdev1\nh\told-form\n");

        assert_eq!(arrangement.hosts["main"], vec!["dev1", "build2"]);
        assert_eq!(arrangement.hosts["other"], vec!["dev1"]);
        assert_eq!(
            arrangement.hosts.len(),
            2,
            "a host with no session is nobody's"
        );
    }

    #[test]
    fn a_file_that_is_half_written_costs_only_what_it_lost() {
        let text = "p\t/home/pp/api\nnonsense\nr\t/home/pp/api\tmain\tnot-a-pane\n\
                    f\t\nr\t/home/pp/api\tmain\t4\nf\t/home/pp/api\n";
        let arrangement = decode(text);

        assert_eq!(arrangement.projects, keys(&["/home/pp/api"]));
        assert_eq!(
            arrangement.rows["/home/pp/api"],
            vec![("main".to_owned(), 4)]
        );
        assert_eq!(
            arrangement.folded,
            BTreeSet::from(["/home/pp/api".to_owned()])
        );
    }

    #[test]
    fn nothing_remembered_changes_nothing() {
        let items = keys(&["a", "b", "c"]);
        assert_eq!(arrange(items.clone(), &[], String::clone), items);
    }

    #[test]
    fn remembered_first_then_the_rest_as_they_came() {
        let items = keys(&["a", "b", "c", "d"]);
        let order = keys(&["c", "a"]);

        assert_eq!(
            arrange(items, &order, String::clone),
            keys(&["c", "a", "b", "d"]),
            "b and d keep their order behind the two that were placed"
        );
    }

    #[test]
    fn an_entry_that_is_gone_leaves_no_hole() {
        let items = keys(&["a", "b"]);
        let order = keys(&["gone", "b"]);

        assert_eq!(arrange(items, &order, String::clone), keys(&["b", "a"]));
    }

    #[test]
    fn moving_starts_from_what_is_on_screen() {
        let natural = keys(&["a", "b", "c"]);
        let mut order = Vec::new();
        shift(&mut order, &natural, &"c".to_string(), false);

        assert_eq!(
            order,
            keys(&["a", "c", "b"]),
            "c moved up one, not to the top"
        );
    }

    #[test]
    fn moving_down_and_back_returns_the_list() {
        let natural = keys(&["a", "b", "c"]);
        let mut order = Vec::new();
        shift(&mut order, &natural, &"a".to_string(), true);
        assert_eq!(order, keys(&["b", "a", "c"]));

        shift(&mut order, &natural, &"a".to_string(), false);
        assert_eq!(order, keys(&["a", "b", "c"]));
    }

    #[test]
    fn the_ends_hold() {
        let natural = keys(&["a", "b"]);
        let mut order = keys(&["a", "b"]);

        shift(&mut order, &natural, &"a".to_string(), false);
        assert_eq!(order, keys(&["a", "b"]), "nothing above the top");

        shift(&mut order, &natural, &"b".to_string(), true);
        assert_eq!(order, keys(&["a", "b"]), "nothing below the bottom");
    }

    #[test]
    fn something_new_arrives_at_the_end_rather_than_reshuffling_the_rest() {
        let mut order = Vec::new();
        shift(&mut order, &keys(&["a", "b"]), &"b".to_string(), false);
        assert_eq!(order, keys(&["b", "a"]));

        // "c" turns up later and nobody has an opinion about it yet.
        assert_eq!(
            arrange(keys(&["a", "b", "c"]), &order, String::clone),
            keys(&["b", "a", "c"])
        );
    }
}
