# Keybinds

Two layers, handled by two different things: keys the sidebar reads while it is
focused, and Zellij keybinds that work from anywhere.

## In the sidebar

Reach it with your usual pane navigation, or `Alt s`. No modifiers: any key held
with Ctrl/Alt/Shift passes straight through to Zellij, so your own bindings keep
working while the sidebar has focus.

| Key | Does |
|---|---|
| `j`, `↓` | next group |
| `k`, `↑` | previous group |
| `Enter` | show the selected group, or the pane under it |
| `Tab` | open a group: its panes underneath it, `├` and `└` — or fold a project |
| `[`, `]` | previous / next project |
| `z` | fold the sidebar to its status rail, or unfold it |
| `J`, `K` | move this project, or this group inside its project |
| `r` | name a project — two with the same name are one |
| `S` | rename this session, prefilled with its name |
| `h` | the machines to watch, over ssh |
| `b` | flip back to the group you were on before |
| `B` | back to the session you came from |
| `o` | open a workspace here on that group's project |
| `w` | a new group in a fresh git worktree of that group's repository |
| `s` | share this session on the web, with Zellij's own share screen |
| `R` | answer an agent waiting on you, in any session on this machine - type it, `Enter` sends - with `reply "true"` in the layout |
| `v` | cycle to the next pane *within* the group on screen |
| `V` | and back the other way |
| `1`–`9` | straight to that pane of the group — the number its frame shows |
| `'` | flip to the pane you were on before this one |
| `a` | add a pane to the group on screen |
| `m` | move what the cursor is on into the group on screen |
| `n` | new agent pane — a new group, or a whole one with `group` in the layout |
| `G` | the same group, in a directory you pick |
| `d` `d` | close what the cursor is on — twice, it cannot be undone |
| `c` `c` | interrupt what it is running — twice, same reason |
| `!` | only what needs you |
| `/` | jump: everywhere you could go, filtered by typing |
| `p` | peek at a group's agent without leaving this session |
| `?` | this list, over the screen |

### Projects

A group is a set of panes; a project is a set of groups - everything working on
one codebase. Groups gather under the git root the hook records, so an agent
started in `crates/core` sits under the same project as one started at the top of
the repository.

Headers only appear once there is more than one project to tell apart: with one,
the header is a line taken from a list twenty columns wide. A header carries the
worst status inside it, so folding a project away never hides an agent that is
waiting for you. `Tab` folds and unfolds, `[` and `]` step between projects, and
`Enter` opens a folded one.

### Getting around a group

A group of five is a group you have to *navigate*, not just cycle. Three ways, all of
them one press: `v` and `V` step forward and back, `1`–`9` go straight to a pane
by the number its own frame shows (`· api 3/5`), and `'` flips between the two you
have been alternating — the agent and its editor, whatever else the group holds.

Each has a global twin, because the point is doing it while the *agent* has the
keyboard: `Alt v`, `Alt V`, `Alt 1`–`Alt 9`, `Alt '`. The number keys are free in
Zellij's own bindings; `1`–`9` mean "go to tab" only inside its tab mode, where
the sidebar never has the keyboard anyway.

### A group somewhere else

`n` starts a group where the group on screen already is, which is right until the
work is somewhere else. `G` — `Alt G` from anywhere — opens a picker instead: the
directories zoxide knows you go to, best first, plus every directory this machine
is already working in. Three letters and `Enter` builds the group there, template
and all. Type an absolute path (or one starting with `~`) and that wins over the
list, so a directory you have never visited is still one keystroke away.

The directory decides where the panes *start*; which project the group files under
is still the hook's answer — `.agenttij`, then the git root — so opening a group in
`crates/core` puts it beside the groups already on that repository rather than in a
project of its own.

No zoxide is not an error: the list is then just the directories in use. And a
path under `/tmp` is the one thing this cannot honour — Zellij rewrites paths a
plugin hands it when they start with `/tmp`, `/host`, `/data` or `/cache`.

### On the web, from a phone

Zellij 0.45 serves a session over its web server, with a mobile UI, so a phone can watch the agents and answer one.
`s` opens Zellij's own share screen (`Ctrl o` then `s` does too), where the session is shared, the server started and a login made; the sidebar does not share anything itself, since that needs a permission of its own.
While the session is shared, the sidebar says so on its first line - `shared on the web`, or `on the web · 2 watching` - for as long as it is true.
For a phone the server has to listen on an address the phone can reach, with a certificate: `web_server_ip`, `web_server_cert` and `web_server_key` in your Zellij config. It serves a live terminal, so mind who can reach it.

### A group in a worktree

Two agents on one repository write over each other's files.
`w` on a group - `Alt w` from anywhere, for the group on screen - makes a git worktree beside that group's repository and starts a new group in it, template and all: `api.worktrees/api-2` on a branch `api-2`, from the commit the group is on.
It files under the same project as the repository, since a worktree is the same code.
Closing the group lets the worktree go with `git worktree remove`, which refuses one holding anything uncommitted: that one stays, and the sidebar says so.
Its branch goes with it through `git branch -d`, which refuses a branch with commits not yet merged - so a branch with work on it stays, and one with none does not pile up.
Only worktrees under `<repo>.worktrees/` are ever removed, so one you made by hand is yours to keep.

### Putting a pane back in a group

A pane can end up as a group of its own without anyone asking for that: opened with
Zellij's own `Alt n`, or by a message that reached a second sidebar rather than
this one.
The sidebar draws what it knows, so those show up at the top level with a `·` and
no age, which looks like a group's hidden panes escaping.

`m` fixes it: put the cursor on the loose pane or group and press it, and it joins
the group on screen - the same anchor `a` uses.
A whole group joins as a whole group, keeping the order of its panes, and what is on
screen stays on screen.

### Naming a session

`S` renames the session, prefilled with the name it has.
Renaming is safe here, which is not obvious: a pane keeps the `ZELLIJ_SESSION_NAME`
it was born with, so every agent already running goes on writing state under the
old name.
The sidebar keeps that old name as an alias, so those files still count as this
session's - measured, a running agent kept its `◐` through a rename instead of
dropping out of the list.

A layout can do it for you.
`session_name "folder"` names the session after the directory it was started in,
once, and only when Zellij made the name up (`sparkling-duck`, two lowercase words
and a dash) - a session you called `api` yourself meant it.
A folder whose name is taken by a live session gets `-2`.

That is what makes a resurrectable session findable a week later, since the name
is the thing Zellij lists.
For attach-or-create by folder, a shell function is still the tighter fit:

```sh
zj() {
    name=${PWD##*/}
    zellij attach "$name" 2>/dev/null || zellij -s "$name" -n agenttij-template
}
```

### Finding a session that is gone

A session Zellij can resurrect is in the palette with what it was working on, not
just its name, and is searchable by that: a week later the animal means nothing.
`⊘` is one that had a sidebar in it and `⊗` is one that did not, and yours sort
first, most recently alive first.

The labels come from two places.
Our own snapshot when there is one, and otherwise Zellij's serialized layout for
that session, whose pane titles are the ones the sidebar wrote - which is why a
session from long before any of this still says what it was.

`Enter` on one resurrects it, and its sidebar rebuilds the groups Zellij did not
keep from its own snapshot - by itself, parked behind the pane you come back to.

### Bringing a workspace back

A session that comes back does this on its own (above). To bring a workspace
into another session, `Alt t` and type `restore`: every workspace the machine
remembers is in the palette, marked `⊞`, with its projects and how many groups it
had, and the projects are searchable. `Enter` builds them again - one group a
second, parked, each in its own directory with its own panes.

The verb is the way in on purpose. A workspace and the session it came from share
a name, and on that name the session always wins the match (the same letters with
a shorter string behind them), which is the right way round: typing a name goes to
the session, typing `restore` gets you the groups.

Needs `session_serialization true` in your Zellij config to be worth much — that
is what lets a session survive a reboot at all. See the README for what each half
brings back.

### A group from a template

A layout can say what panes a group starts with — `group "claude; nvim .; lazygit"`
in the sidebar's configuration — and then `n` opens all of them, the first on
screen and the rest parked behind it on `v`. The group the session opens with gets
them too. See the README for the whole of it, and one catch: `Alt g` has to carry
the same `group` as the layout, or Zellij treats it as a different sidebar —
`./scripts/install.sh` reads the line out of the layouts and writes it into the
binds, so re-running it after editing a template is the whole of keeping them in
step.

`a` is deliberately not templated — it adds one plain pane, because that is what
"one more" means.

### Following work without moving it

`o` opens a group here on the selected group's project — the same code, in the
session you are already in, leaving the agent where it is. That is what people
usually mean by wanting a group in two places, and the only version of it that is
not a lie: a pane belongs to the session that owns it. On a project header it
uses the project's own directory, and on a project you have *named* it uses one
of its roots, since a name is not a place.

`B` goes back to the session you came from, which makes `Enter` into another
session a round trip rather than a one-way door. The two sidebars are different
plugin instances in different processes, so the one you leave writes the name
down and the one you arrive in reads it off the scan that was already running.

### The bar

A plugin pane with `bar "true"` is one line of counts rather than a column of
groups (see the README). It has no keys and never takes focus — a status bar you
have to dismiss is not a status bar — and it reads the same state files the
sidebar does, so it works on its own.

It takes `scope` like everything else, and the default is every agent on the
machine. A bar next to a `scope "session"` sidebar will therefore say more than
the sidebar does, which is usually the point; add `scope "session"` to it if you
would rather they agreed.

### Groups on another machine

A machine running the controller (`layouts/agenttij-remote.kdl`) publishes its
groups, and the sidebar here draws them as groups rather than as lone panes: `⇥ api 3`
opens with `Tab` and lists its panes, named after what runs in them over there.

Those groups do not need an agent in them. A session on that machine with nothing
but a shell in it is still somewhere to go, and the controller says so — the same
way a plain pane is a group on this machine.

The keys then mean the same thing they mean here, and are carried out by that
machine because only a plugin inside a session can suppress a pane:

| key | on a group somewhere else |
|---|---|
| `v` | cycles that group, over there |
| `a` | adds a pane to it, over there, where the agent is working |
| `Enter` | attaches to the session; on one of its panes, shows that pane |
| `d` `d` | closes it, over there |

Every one of those is `zellij -s <session> pipe --name <what>` over ssh. It
carries no `--plugin`, which is deliberate: a plugin's identity is its url *and*
its configuration, and we cannot know the configuration a layout on another
machine chose — a bare pipe reaches whatever is listening.

Without a controller over there, `a` still works: the pane is opened with
`new-pane` and the session gathered into a Zellij stack, one pane expanded and the
rest as title lines. It looks similar and is not the same thing, which is the
argument for putting the controller on the machines you watch.

### Machines

`h` opens the list of machines to watch, prefilled with the ones already being
watched, so adding and removing one are the same edit: type a comma-separated
list of ssh hosts and press `Enter`. It is remembered for *this session* — which boxes you care about is part of what
you are working on, so a session you open tomorrow for something else starts with
none. A machine you drop takes its groups with it immediately: they were only ever
its answer to a question that has stopped being asked.

A layout can name hosts too, and those are watched in every session that uses it
— that is the difference between the two ways of saying it. Both are watched; `scope "session"` does not
hide them, because how far to look on *this* machine is a different question from
which other machines you asked about.

There is a container for trying this without a second machine:
`scripts/testbox.sh up` prints a host string to paste into `h`, and
`scripts/testbox.sh down` removes it. It runs a real zellij session with two
panes and a state file each, so its groups peek at actual pane contents and `Enter`
attaches to something.

### Groups somewhere else

`⇢` marks a group in another session on this machine: `Enter` there detaches and
reattaches, which is what going there costs. `⇥` marks one on another machine
(see `hosts` in the README): `Enter` opens a pane here attached to that session,
since Zellij can only show panes it owns. That pane takes the slot and joins the
group you were on, the way `a` does — so `v` gets you back to what you were doing,
and it inherits that group's directory rather than arriving in no project at all. `p` peeks at either without moving.

Since 0.45 that pane is a Zellij session nested inside yours, and Zellij asks what to do with it the first time: `1` zooms it to the whole screen, `2` or `Esc` lets the pane control it while it has focus.
Either way your keys then go to the session over there while that pane has focus - `Alt m` included, which becomes that machine's to answer - and `Ctrl o` then `]` hands them back to this one.
`nested_session_handling "descend"` in your Zellij config skips the question; it applies to every nested session, so it is yours to set.
`a` with the cursor on the remote group adds a pane over there from the sidebar without going through the nested session.

### What the first column means

`›` is the cursor — where the next key lands. `▪` is the group that is actually on
screen. They are the same thing until you open a pane somewhere else, and then
they are not: `Alt g` puts a new group in front of you, and a sidebar that marked
only one of the two would be telling you the wrong one. The cursor now follows a
group you create, so the two agree again straight afterwards.

### Groups, not panes

In solo mode (`solo "true"`, which the workspace layout ships) a **group is a set
of panes**: an agent plus whatever you put beside it with `a` — an editor, a log —
of which exactly one is on screen. Companions get no group of their own; the group
*is* the agent session. Each group remembers which member you were last on, so
coming back to it puts you where you left off.

`Tab` opens a group up: its panes are listed underneath, indented and named after
whatever is running in them — `nvim`, `lazygit` — or after the group itself when
that is just a shell. `Enter` on one goes straight to that pane rather than to
whichever the group was last on. Groups owning a single pane have nothing to open, so `Tab` leaves them
alone.

`v` moves *inside* a group without opening it. `b` moves *between* groups, flipping
between the last two. Both matter more as `Alt v` and `Alt b` below, since the point is doing them
while you are typing at the agent.

Every pane belongs to exactly one group. A pane the sidebar does not recognise
becomes a group of its own, so a plugin reload costs you the grouping and never
access to a pane.

### Enter

| Situation | What happens |
|---|---|
| A group in this session, `solo "true"` | its current pane takes the slot; the previous one is parked (still running) |
| A group in this session, otherwise | plain pane focus |
| An agent elsewhere (`⇢` in the list) | detaches this client and reattaches to that session, landing on the agent |

### Peeking

`p` opens the agent's pane over the screen, live: Zellij draws it inside the peek.
It reaches panes anywhere - another session, a background tab, a session nobody is attached to - and does not disturb the target.

The peek is another instance of this plugin, opened as a popup, which takes every key: any key closes it, Zellij's own bindings included.
A popup rather than a floating pane, because Zellij saves floating panes with the session, and a peek open when it was saved came back after a restart.
The list `?` opens, the palette `/` opens and the picker `G` opens are popups for the same reason.
The bindings that open them from any pane (`Alt ?`, `Alt t`, `Alt G`) still open floating panes, because a binding cannot open a popup.
From a sidebar on the right a popup sits against the right edge of the screen: Zellij never places one left of the pane that asked for it.

`r` names the project the cursor is on: type, `Enter` keeps it, `Esc` drops it,
and while you are typing the keyboard belongs to the name — a `d` in a project
name is a letter, not a key. Enter with nothing typed gives the project its
directory back.

There is a second way to say it, for when the answer belongs to the code rather
than to you: a `.agenttij` file. The hook looks for one above the working
directory and takes its first line as the project name — an empty file means
"named after this directory" — so `~/code/acme/.agenttij` puts every repository
beneath it in one project, on every machine and for everyone who checks it out.
Panes that never report are asked the same question, once per directory, so a
plain shell in one of those repositories lands there too. `r` still wins over a
marker, since it is the more specific thing to have said.

Naming is also how two repositories become one project. A front end and a back
end have different git roots and no shared parent worth grouping by, so nothing
can join them except you saying they are the same thing: name both `acme` and
they are one project, keeping their own group names inside it. Naming one the same
as a project that is already on screen joins that one too, even though it is
still keyed by its path — the name being compared is the one you can see, or you
would get two identical headers and no way to tell why. Every agent started
in either lands there afterwards without being told again, since the name is
remembered against the git root rather than against the agent. Naming a project
that is already several repositories renames all of them, so it stays together.

`J` and `K` move things rather than the cursor: a project among the projects, a
group among the groups of its project. Panes inside a group are left alone — their
order is the order they joined in, which is what `v` cycles through.

The sidebar sorts by what needs you until you have an opinion; from the first
time you move something, what you arranged stays arranged, and anything that
turns up later lands after it rather than in the middle of it. An arrangement
outlives the plugin: order and folds are written to
`${XDG_CACHE_HOME:-~/.cache}/agenttij/order` whenever you change either, and read
back when a sidebar starts, so a reload — or tomorrow — finds the projects where
you left them and the ones you folded away still folded. Groups are remembered per
session, since a pane id means nothing once its session is gone; projects are
remembered by path, so they keep their order everywhere. Shift is the only
modifier the sidebar reads — every other one still passes straight through to
your own Zellij bindings.

`!` shows only agents that need you — every project, every session, nothing else
— and the bottom line says so while it is on. Press it again for the whole list.

`c` interrupts: the byte Ctrl-C would send, so whatever the agent is running
stops and the pane stays. On a project it interrupts every agent in it. Like `d`
it asks first, and for the same reason. (Zellij's own "send SIGINT to pane" call
signals the pane's *shell*, which ignores it — measured; this is why the plugin
asks for `WriteToStdin`, and that one byte is the only thing it ever writes.)

`d` on a group closes the group: the pane you can see and every pane parked behind
it, agents included. `d` on a pane listed under an opened group closes only that
pane, and `d` on a project closes everything in it. Either way the first press only arms it — the bottom line names what is
about to go and how many panes go with it — and *any* other key cancels. Closing
the group you were looking at puts the group below it on screen (the one above, if it
was the last), rather than leaving the workspace empty. Groups in
another session are not ours to close, so `d` does nothing on them.

### Jumping

`/` in the sidebar, or `Alt t` from anywhere, opens a floating list of every
agent on the machine, every pane in this session, every live session, and every
session Zellij can bring back. Type to narrow it — letters have to appear in
order, and ones that arrive together or at the start of a word count for more, so
three letters usually gets there. A project name finds its agents even when they
are not called after it. `Enter` goes, `Esc` closes, `Up`/`Down` or `Tab` move.

Going somewhere in this session is a focus. Going to another session detaches and
reattaches, which is what jumping there means; a dead one comes back on the way.
It is the same plugin as the sidebar in another mode, so it needs no separate
install and no separate permissions — and `Alt t` finds the palette already open
rather than stacking a second one, as long as its configuration matches, which is
why the installer writes that configuration verbatim.

## From anywhere in Zellij

Installed by `scripts/install.sh` into your Zellij config, as a
marker-delimited `shared_except "locked"` block placed **inside** your existing
`keybinds` block.

That placement is not cosmetic. Zellij reads keybindings with
`kdl_config.get("keybinds")`, which returns only the *first* matching node, so a
second top-level `keybinds` block parses cleanly, passes `zellij setup --check`,
and is then silently ignored. Children of the first block are all iterated, which
is why the bindings go in there.

| Key | Does |
|---|---|
| `Alt ?` | every key - the sidebar's and these - from any pane |
| `Alt s` | focus the sidebar |
| `Alt v` | cycle to the next pane in the group on screen |
| `Alt b` | flip back to the group you were on before |
| `Alt g` | new group — a new agent pane |
| `Alt w` | new group in a fresh git worktree of the group on screen's repository |
| `Alt m` | add a pane to the group on screen |
| `Alt a` | summon a sidebar in whatever session you are in, floating |
| `Alt t` | jump, from anywhere — no sidebar needed |
| `Alt ]` | fold the sidebar to a status rail; `Alt [` unfolds it - Zellij's own keys |

`Alt g` and `Alt m` are `n` and `a` without going through the sidebar first —
`Alt m` adds to the group *on screen*, which is why `a` does the same rather than
using the cursor: the two would otherwise disagree.

`Alt a` is the way out of a session with no sidebar of its own, the one you land
in after jumping. It focuses an existing sidebar rather than stacking duplicates.

`Alt ]` is `NextSwapLayout`, a Zellij default; the shipped layouts define a
`rail` variant for it to switch to. Folding is a swap layout rather than
something the plugin does because it has to be *exact*: the sidebar returns to
the same side at the same percentage width. A plugin can only resize itself in
coarse asynchronous steps, so the width drifts; and hiding the pane is worse,
since a suppressed pane comes back wherever Zellij decides to put it.

`z` in the sidebar does it in one press either way: it asks Zellij for the `rail` or `sidebar` swap layout by name, which 0.46 can do, so it never lands on the wrong one.
`Alt ]` and `Alt [` stay Zellij's own keys, because they cycle the swap layouts of every layout you use, not only these.
Unfold with `Alt [` (`PreviousSwapLayout`), not a second `Alt ]`.
Zellij keeps your starting layout in the cycle as well, and with two panes on screen it always fits: going forward past the rail wraps round to it, and the next `Alt ]` lands on `sidebar` - the same arrangement under another name - so the fold after that takes two presses.
With `Alt ]` to fold and `Alt [` to unfold, every press does one thing, and a rail stays a rail when you open panes (measured).
The one press left over is a session that has never had a pane added: it still sits on that starting layout, and its very first `Alt ]` lands on `sidebar`.
`sidebar` exists so that opening a pane does not fold the sidebar on its own (see the swap-layout trap in AGENTS.md).

On the rail the sidebar shows one status glyph per group, centred, and every key
still works.

Change any of ours with the installer:

```sh
AGENTTIJ_KEYBIND="Alt w" AGENTTIJ_FOCUS_KEYBIND="Alt e" \
AGENTTIJ_CYCLE_KEYBIND="Alt r" AGENTTIJ_BACK_KEYBIND="Alt t" \
AGENTTIJ_NEW_KEYBIND="Alt y" AGENTTIJ_ADD_KEYBIND="Alt u" \
    ./scripts/install.sh
```

Or edit the `// agenttij:begin … // agenttij:end` block directly. Re-running the
installer regenerates that block, so edits inside it are replaced — keep your own
bindings outside it. `--no-keybind` skips it, and `--uninstall` removes it,
restoring the file byte for byte.

Two things to know:

- **Keybinds are read when a session starts.** Sessions already running when you
  installed will not have them — the usual reason a binding "does not work".
  Start a new session, or use the commands below.
- **Every `MessagePlugin` binding repeats the layout's plugin configuration.** Zellij
  identifies a plugin by its url *and* its configuration, so a message that does
  not match launches a *second* sidebar instead of reaching yours. Change `scope`
  or `solo` in a layout and you must change the bindings to match.

## Without keybinds

Useful in a session that predates the install.

Summon a sidebar — the `--` is required, Zellij will not take the url without it:

```sh
zellij plugin --floating -- "file:$HOME/.config/zellij/plugins/agenttij.wasm"
```

Fold to the rail and back:

```sh
zellij action apply-tiled-swap-layout rail
zellij action apply-tiled-swap-layout sidebar
```

Cycle a group's panes, or flip groups. `--name` is the action; `-c` must match the
layout's plugin configuration:

```sh
zellij pipe --plugin "file:$HOME/.config/zellij/plugins/agenttij.wasm" \
    -c 'scope=session,solo=true' --name cycle
```

## Not ours, but worth knowing

| Key | Does |
|---|---|
| Zellij's fullscreen toggle (`Ctrl p`, then `f` by default) | expands the focused pane over the whole tab, sidebar included, and back |

The shipped layouts size the sidebar as a percentage rather than a fixed number
of columns, because a pane declared `size=26` cannot be resized at all — not by a
plugin, and not by Zellij's own `resize`.
