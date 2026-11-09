//! Fitting agent rows into a narrow sidebar.

use crate::agent::{Agent, Kind, Status};

/// Below this width a row shows only its status glyph — a label and an age do
/// not fit, and half a word is worse than none.
pub const RAIL_MAX_COLS: usize = 8;

/// How much of its name a row keeps before what it changed is dropped instead.
const NAME_BEFORE_CHANGES: usize = 8;

/// One sidebar row: `<glyph> <label>       <age>`, exactly `width` wide so the
/// age column lines up down the list.
///
/// Colour and selection are the plugin's business; this is only the layout.
/// `current_session` marks which rows are local: an agent elsewhere is prefixed
/// with `⇢`, because reaching it costs a detach and that should never be a
/// surprise.
pub fn row(agent: &Agent, now: u64, width: usize, current_session: &str) -> String {
    let (glyph, rest) = row_parts(agent, now, width, current_session);
    format!("{glyph}{rest}")
}

/// A row split where its colour changes: the status cell, then everything else.
///
/// The caller paints the first part and leaves the second alone, which is why
/// this is split at all — the glyph carries the status colour and the label must
/// not.
pub fn row_parts(agent: &Agent, now: u64, width: usize, current_session: &str) -> (String, String) {
    let glyph = match agent.kind {
        // A project says whether it is open, in the status colour of the worst
        // thing inside it — folding a blocked agent away must still show yellow.
        Kind::Project { folded: true } => '▸',
        Kind::Project { folded: false } => '▾',
        // A pane listed under its row has no status of its own. Its mark is not
        // here but in the indent, where it lines up under the label of the row
        // it belongs to — see `indent`.
        Kind::Pane { .. } => ' ',
        Kind::Row => agent.status.glyph(),
    };

    // On a rail there is room for the status and nothing else, so centre it
    // rather than leaving it hanging off the left edge.
    if width < RAIL_MAX_COLS {
        if width == 0 {
            return (String::new(), String::new());
        }
        let left = (width - 1) / 2;
        return (
            format!("{}{glyph}", " ".repeat(left)),
            " ".repeat(width - 1 - left),
        );
    }

    let project = matches!(agent.kind, Kind::Project { .. });
    // A project has no age of its own and is nowhere in particular, so it spends
    // both columns on the count of what it holds.
    let age = if project {
        String::new()
    } else {
        age(now, agent.reported_at)
    };
    // Another session is a detach away; another machine is an ssh away. They are
    // different distances and get different marks.
    let elsewhere = if project || (agent.host.is_empty() && agent.session == current_session) {
        ""
    } else if agent.host.is_empty() {
        "⇢"
    } else {
        "⇥"
    };
    // A row that owns more than one pane says so; one that does not stays quiet.
    // A project always says, because the number is the point of the line.
    let owned = if project || agent.panes > 1 {
        format!("{}", agent.panes)
    } else {
        String::new()
    };
    // A pane listed under its row is indented, and marked: the indent alone left
    // it one space away from a folded project (`▸ name 3`), and the two read as
    // the same kind of thing. A branch says whose it is and nothing else in the
    // list looks like it.
    let indent = match agent.kind {
        // One level goes to the mark itself, so the branch sits under the label
        // of the row it belongs to rather than a column further out.
        Kind::Pane { last } => format!(
            "{}{} ",
            " ".repeat(agent.depth.saturating_sub(1)),
            if last { '└' } else { '├' }
        ),
        _ => " ".repeat(agent.depth),
    };

    // Everything right of the name, one space apart.
    let right_of = |parts: &[&str]| {
        parts
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
    };
    // The glyph, its space and the space before the right-hand side, the marker
    // and the indent: what every row spends before its name.
    let fixed = 3 + elsewhere.chars().count() + indent.chars().count();
    let mut right = right_of(&[&owned, &age]);
    // What the agent changed is the first thing to go: a name you can read
    // matters more than a number you can only read beside one.
    if let Some((added, removed)) = agent.changes.filter(|_| !project) {
        let with = right_of(&[&changes(added, removed), &owned, &age]);
        let room = width.saturating_sub(fixed + with.chars().count());
        if room >= agent.label().chars().count().clamp(1, NAME_BEFORE_CHANGES) {
            right = with;
        }
    }
    let reserved = fixed + right.chars().count();
    if width <= reserved {
        let rest = truncate(&format!(" {elsewhere}{}", agent.label()), width - 1);
        return (glyph.to_string(), rest);
    }

    let label_width = width - reserved;
    let label = truncate(agent.label(), label_width);
    let gap = " ".repeat(label_width - label.chars().count());
    (
        glyph.to_string(),
        format!(" {indent}{elsewhere}{label}{gap} {right}"),
    )
}

/// `+120−30`, with thousands shortened so a big change cannot push the name off
/// the row.
pub fn changes(added: u32, removed: u32) -> String {
    let short = |lines: u32| match lines {
        0..=999 => lines.to_string(),
        1_000..=9_999 => format!("{}.{}k", lines / 1_000, lines % 1_000 / 100),
        _ => format!("{}k", lines / 1_000),
    };
    format!("+{}−{}", short(added), short(removed))
}

/// What a pane in a row calls itself: what the agent is doing, the row's name,
/// and where you are in the row.
///
/// The status glyph is here because a pane frame is the one piece of the sidebar
/// you can see while looking at the agent itself. Colour would be better and is
/// not available: Zellij's `set_pane_color` sets a pane's default *text* colours,
/// so using it would repaint the agent's own output.
///
/// A row of one still gets its status; it just has no position worth showing.
/// What the agent changed goes on the end, for reviewing it from the frame.
pub fn pane_title(
    row: &str,
    status: Status,
    index: usize,
    count: usize,
    changed: Option<(u32, u32)>,
) -> String {
    let glyph = status.glyph();
    let mut title = if count > 1 {
        format!("{glyph} {row} {}/{count}", index + 1)
    } else {
        format!("{glyph} {row}")
    };
    if let Some((added, removed)) = changed {
        title.push(' ');
        title.push_str(&changes(added, removed));
    }
    title
}

/// The row's name, from a title [`pane_title`] wrote.
///
/// Zellij keeps a renamed pane's name across a resurrection, and the pane it
/// brings back cannot say where it works until it is started - so its title is
/// all there is to call it by. Read as a shell's title, `· api 1/3` is the path
/// `· api 1` and `3`, which is what the row was called.
pub fn own_title(title: &str) -> Option<&str> {
    let (glyph, rest) = title.split_once(' ')?;
    let ours = [
        Status::NeedsInput,
        Status::Unread,
        Status::Running,
        Status::Done,
        Status::Idle,
        Status::Unknown,
        Status::Pane,
    ]
    .iter()
    .any(|status| glyph.chars().eq([status.glyph()]));
    if !ours {
        return None;
    }
    // What changed, then the position: each the last word, when it is one.
    fn strip(name: &str, is: impl Fn(&str) -> bool) -> &str {
        match name.rsplit_once(' ') {
            Some((before, word)) if is(word) => before.trim_end(),
            _ => name,
        }
    }
    let name = strip(rest.trim_end(), |word| {
        word.starts_with('+') && word.contains('−')
    });
    let name = strip(name, |word| {
        word.split_once('/').is_some_and(|(at, of)| {
            [at, of]
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
    });
    Some(name).filter(|name| !name.is_empty())
}

/// One line for a status bar: how many agents are in each state, then whoever
/// most wants you.
///
/// Counts first because they are the part that fits: a bar is one line of a
/// screen someone is working in, and the name is what gets truncated when the
/// window is narrow.
pub fn bar(agents: &[Agent], now: u64, width: usize) -> String {
    let count = |status: Status| agents.iter().filter(|agent| agent.status == status).count();
    let mut out = String::new();
    for status in [
        Status::NeedsInput,
        Status::Unread,
        Status::Running,
        Status::Done,
        Status::Idle,
    ] {
        let many = count(status);
        if many > 0 {
            out.push_str(&format!("{}{many} ", status.glyph()));
        }
    }

    // Sorted by status already means the first is the one that wants you most.
    match agents.iter().min_by_key(|agent| agent.status) {
        Some(agent) if agent.status <= Status::Running => {
            out.push_str(&format!(
                "· {} {}",
                agent.label(),
                age(now, agent.reported_at)
            ));
        }
        // Nothing running and nothing waiting: the counts have said everything
        // there is to say, and an empty bar would look broken.
        _ if out.is_empty() => out.push_str("no agents"),
        _ => {}
    }
    truncate(out.trim_end(), width)
}

/// First row to show, so the cursor stays visible in a list taller than the
/// pane. Keeps the cursor on the last line while scrolling down.
pub fn scroll_offset(cursor: usize, capacity: usize) -> usize {
    if capacity == 0 || cursor < capacity {
        return 0;
    }
    cursor + 1 - capacity
}

/// Compact age, at most four characters wide so the column never wobbles.
pub fn age(now: u64, reported_at: u64) -> String {
    if reported_at == 0 {
        return "-".to_string();
    }
    span(now.saturating_sub(reported_at))
}

/// The same, for something that already knows how long ago it was — a
/// resurrectable session carries its own age rather than a timestamp.
pub fn span(seconds: u64) -> String {
    match seconds {
        0..=9 => "now".to_string(),
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// Truncates to a display width, marking the cut with `…` so a clipped name is
/// never mistaken for a short one.
pub fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    match width {
        0 => String::new(),
        1 => "…".to_string(),
        _ => text.chars().take(width - 1).chain(['…']).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Status;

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

    #[test]
    fn a_row_is_glyph_label_and_right_aligned_age() {
        let agent = agent(Status::Running, 900, "/home/pp/api");
        assert_eq!(row(&agent, 1_020, 20, "sess"), "◐ api             2m");
    }

    #[test]
    fn a_pane_listed_under_its_row_is_indented() {
        let mut child = agent(Status::Pane, 0, "");
        child.title = "nvim".into();
        child.depth = 1;
        child.kind = Kind::Pane { last: false };

        let row = row(&child, 1_020, 20, "sess");
        assert_eq!(row, "  ├ nvim           -", "a branch off the row above it");

        // The last one closes the branch, so a row's end reads without counting.
        child.kind = Kind::Pane { last: true };
        // `super::` because the line above shadows the function with its output.
        assert_eq!(
            super::row(&child, 1_020, 20, "sess"),
            "  └ nvim           -"
        );
        assert_eq!(row.chars().count(), 20);
    }

    #[test]
    fn a_row_with_companions_shows_how_many_panes_it_owns() {
        let mut agent = agent(Status::Running, 900, "/home/pp/api");
        agent.panes = 3;

        assert_eq!(row(&agent, 1_020, 20, "sess"), "◐ api           3 2m");
        // One pane is the normal case and says nothing.
        agent.panes = 1;
        assert_eq!(row(&agent, 1_020, 20, "sess"), "◐ api             2m");
    }

    #[test]
    fn every_row_fits_its_width_exactly() {
        let cases = [
            agent(Status::Running, 900, "/home/pp/api"),
            agent(
                Status::NeedsInput,
                1_019,
                "/home/pp/a-very-long-project-name",
            ),
            agent(Status::Unknown, 0, ""),
            Agent {
                panes: 4,
                ..agent(Status::Done, 900, "/home/pp/with-companions")
            },
            Agent {
                panes: 3,
                changes: Some((12_345, 678)),
                ..agent(Status::Unread, 900, "/home/pp/changed")
            },
        ];

        for agent in &cases {
            for width in 1..40 {
                let row = row(agent, 1_020, width, "sess");
                let rendered = row.chars().count();
                if width < RAIL_MAX_COLS {
                    // A rail row is padded, so it still fills its width.
                    assert_eq!(rendered, width, "{row:?} as a rail at width {width}");
                } else if width
                    > 3 + age(1_020, agent.reported_at).chars().count()
                        + if agent.panes > 1 { 2 } else { 0 }
                {
                    assert_eq!(rendered, width, "{row:?} at width {width}");
                } else {
                    assert!(rendered <= width, "{row:?} overflows width {width}");
                }
            }
        }
    }

    #[test]
    fn a_rail_centres_the_status_and_shows_nothing_else() {
        let agent = agent(Status::Done, 1_000, "/home/pp/agenttij");

        assert_eq!(row(&agent, 1_020, 5, "sess"), "  ✓  ");
        assert_eq!(row(&agent, 1_020, 4, "sess"), " ✓  ");
        assert_eq!(row(&agent, 1_020, 1, "sess"), "✓");
        assert_eq!(row(&agent, 1_020, 0, "sess"), "");
    }

    #[test]
    fn a_rail_row_never_leaks_a_partial_label() {
        let agent = agent(Status::Running, 900, "/home/pp/api");
        for width in 1..RAIL_MAX_COLS {
            let (glyph, rest) = row_parts(&agent, 1_020, width, "sess");
            assert_eq!(glyph.trim(), "◐", "at width {width}");
            assert!(rest.trim().is_empty(), "{rest:?} at width {width}");
        }
    }

    #[test]
    fn only_the_glyph_is_in_the_coloured_part() {
        let agent = agent(Status::Running, 900, "/home/pp/api");
        let (glyph, rest) = row_parts(&agent, 1_020, 20, "sess");

        assert_eq!(glyph, "◐");
        assert!(rest.starts_with(' ') && rest.contains("api"));
    }

    #[test]
    fn a_pane_says_where_it_sits_in_its_row() {
        assert_eq!(pane_title("api", Status::Idle, 0, 3, None), "○ api 1/3");
        assert_eq!(pane_title("api", Status::Idle, 2, 3, None), "○ api 3/3");
        // A row of one is just a pane; the position would be noise.
        assert_eq!(
            pane_title("api", Status::Idle, 0, 1, None),
            "○ api",
            "no position in a row of one"
        );
        assert_eq!(
            pane_title("api", Status::Done, 0, 3, Some((120, 30))),
            "✓ api 1/3 +120−30"
        );
    }

    #[test]
    fn a_title_of_ours_is_read_back_as_the_row_it_names() {
        for (status, index, count, changed) in [
            (Status::Pane, 0, 3, None),
            (Status::Done, 2, 3, Some((120, 30))),
            (Status::NeedsInput, 0, 1, None),
            (Status::Idle, 0, 1, Some((1, 0))),
        ] {
            let title = pane_title("my api", status, index, count, changed);
            assert_eq!(own_title(&title), Some("my api"), "{title}");
        }
        assert_eq!(own_title("pp@host:~/api"), None);
        assert_eq!(own_title("~/api 1/3"), None, "no glyph, not ours");
        assert_eq!(own_title("· "), None);
        assert_eq!(
            own_title("· 1/3"),
            Some("1/3"),
            "a name is never only a position"
        );
    }

    #[test]
    fn a_finished_row_says_what_it_changed_while_its_name_still_fits() {
        let mut agent = agent(Status::Done, 900, "/home/pp/api");
        agent.changes = Some((120, 30));
        assert_eq!(row(&agent, 1_020, 24, "sess"), "✓ api         +120−30 2m");

        // Narrower, the number goes before the name does.
        let mut long = agent.clone();
        long.cwd = "/home/pp/agenttij-feature".into();
        assert!(row(&long, 1_020, 30, "sess").contains("+120−30"));
        assert_eq!(row(&long, 1_020, 20, "sess"), "✓ agenttij-featu… 2m");
        assert_eq!(row(&agent, 1_020, 12, "sess"), "✓ api     2m");
    }

    #[test]
    fn big_changes_stay_short() {
        assert_eq!(changes(7, 0), "+7−0");
        assert_eq!(changes(1_234, 56_789), "+1.2k−56k");
    }

    #[test]
    fn a_bar_counts_first_and_names_what_wants_you() {
        let line = bar(
            &[
                agent(Status::NeedsInput, 40, "/home/pp/api"),
                agent(Status::Running, 90, "/home/pp/web"),
            ],
            100,
            40,
        );

        assert!(line.starts_with("⚠1 ◐1"), "{line}");
        assert!(line.contains("api"), "{line}");

        // Unread work counts beside what is blocked, and is named when nothing is.
        let line = bar(
            &[
                agent(Status::Unread, 40, "/home/pp/api"),
                agent(Status::Running, 90, "/home/pp/web"),
            ],
            100,
            40,
        );
        assert!(line.starts_with("●1 ◐1 · api"), "{line}");
    }

    #[test]
    fn a_bar_with_nothing_to_say_says_so() {
        assert_eq!(bar(&[], 0, 20), "no agents");
        // Idle agents are still counted; they are just not named, because
        // nothing is waiting on you.
        assert_eq!(bar(&[agent(Status::Idle, 0, "/x")], 0, 20), "○1");
    }

    #[test]
    fn scrolling_holds_the_cursor_on_screen() {
        assert_eq!(scroll_offset(0, 5), 0);
        assert_eq!(scroll_offset(4, 5), 0);
        assert_eq!(scroll_offset(5, 5), 1);
        assert_eq!(scroll_offset(9, 5), 5);
    }

    #[test]
    fn scrolling_a_pane_with_no_room_does_not_panic() {
        assert_eq!(scroll_offset(3, 0), 0);
    }

    #[test]
    fn ages_stay_short() {
        assert_eq!(age(1_000, 1_000), "now");
        assert_eq!(age(1_000, 970), "30s");
        assert_eq!(age(1_000, 400), "10m");
        assert_eq!(age(50_000, 1_000), "13h");
        assert_eq!(age(1_000_000, 1_000), "11d");

        for (now, reported) in [
            (1_000u64, 1_000u64),
            (1_000, 970),
            (1_000, 400),
            (10_000_000, 1),
        ] {
            assert!(age(now, reported).len() <= 4, "{now}/{reported} too wide");
        }
    }

    #[test]
    fn unknown_age_is_a_dash() {
        assert_eq!(age(1_000, 0), "-");
    }

    #[test]
    fn a_clock_that_went_backwards_does_not_panic() {
        assert_eq!(age(500, 1_000), "now");
    }

    #[test]
    fn truncation_marks_the_cut() {
        assert_eq!(truncate("agenttij", 20), "agenttij");
        assert_eq!(truncate("agenttij", 8), "agenttij");
        assert_eq!(truncate("agenttij", 5), "agen…");
        assert_eq!(truncate("agenttij", 1), "…");
        assert_eq!(truncate("agenttij", 0), "");
    }

    #[test]
    fn truncation_counts_characters_not_bytes() {
        assert_eq!(truncate("wörk-tréé", 5).chars().count(), 5);
    }
}
