# Where this could go

A plan, not a promise.
Everything here was checked against Zellij 0.46.1's plugin API before being written down; where something is impossible it says so rather than proposing a shape for it.

The reader to keep in mind: someone with four projects open, two agents working, one of them stuck on a question, and a remote box with two more.

## What the walls are

Measured, not assumed, and every idea below is bent around them.

- **Panes belong to the session that owns them.**
  Nothing in the plugin API moves a pane across sessions, so any feature phrased as "share a pane with another session" has to become something else.
  Since 0.46 a plugin can show one, though: a live view draws a pane of any session on the machine inside the plugin's own, which is what a peek is.
- **The tick is the whole cost.**
  Idling beside five groups of three the sidebar costs about 8ms of CPU a second, and the scan is 5ms of it.
  Anything that adds a poll adds the same again, which is why what the hook can count once - a project, what an agent changed - is counted there.
- **Filesystem events cannot help.**
  `watch_filesystem` starts one watcher per session rooted at the session's cwd, so it can never watch `/tmp/agenttij`.
  The poll stays; it can only get cheaper.
- **A plugin's identity is its url plus its configuration.**
  Two pieces that want to talk must agree on both, exactly.
- **Suppressed panes forget their geometry.**
  Every layout idea that "just moves panes around" pays for this.
  Closing one un-hid it until 0.46.
- **A notification says that something happened, not what.**
  Since 0.46 the bell and OSC 9 and 777 reach a plugin as attention (`PaneAttentionChanged`): `NeedsYou`, with the notification's text.
  Only for a pane out of sight, though: one on screen is marked seen at once (measured).
  Agents notify when a turn ends as well as when they ask something, so attention cannot tell waiting from done, and output going quiet is what reading the screen already sees.
  OSC 7501 is the one that says which: a program saying it is working, blocked or done, which Claude Code sends by itself.
  An agent that sends none of these and has no hook stays invisible unless its pane is read.

## Built

- **Projects**: groups gathered under the repository they work in, folded to one line carrying the worst status inside; worktrees of one repository are one project.
- **The blocked queue** (`!`) and **interrupting an agent** (`c` `c`).
- **Status in the pane frame**, as a glyph in the title: `set_pane_color` would repaint the agent's own output.
  Left out where the agent reports to Zellij, which then draws its own marker in the frame.
- **Status from Zellij**: an agent that reports itself with OSC 7501 needs no hook, and what it reports wins over its hook's file.
- **Reach**: ssh hosts, a controller on the machines you watch, handoff (`o`), flipping back across sessions (`B`).
- **The palette** (`/`, `Alt t`): every group, project, session, host and resurrectable session; and the directory picker (`G`), which is the project launcher.
- **The bar** and **notify**: a bar with `notify` set is the notifier, so there is no separate plugin for it.
- **Workspaces that outlive the machine**: a snapshot per run, rebuilt by the session itself when it comes back, or from the palette into another.
  A Claude Code agent comes back in its conversation, `claude --resume <id>`, in Zellij's own record of the pane on screen and in the snapshot for the rest.
- **Unread finished work**: `●` until the group has been on screen with someone looking, or peeked at.
- **What an agent left uncommitted**, `+120−30`, counted by the hook when it finishes.
- **Worktree groups** (`w`, `Alt w`): a new group in a fresh git worktree, let go of when the group closes unless it holds work.
- **Status for agents without a hook**, read off their screens with `dump-screen`, and found by what they run as well as by title.
  What a pane runs and where it works is heard from Zellij as it changes (`CommandChanged`, `CwdChanged`), not asked a pane at a time.
- **A live peek**: Zellij's own view of the pane, in colour, for any session on the machine; a pane on another machine is still read over ssh.
  A popup rather than a floating pane, as are the list, the palette and the picker the sidebar opens: Zellij saves floating panes with the session, and one open when it was saved came back after a restart.
  It cost `ReadPaneContents`, the first permission added since the installer started granting them, so the installer has to run again after an update: a session still running an older build rewrites the grant without it, and the next sidebar sits on an invisible prompt.
- **On the web**: `s` opens Zellij's share screen, and the sidebar says on its first line while the session is shared.
- **Answering a waiting agent** (`R`, with `reply "true"` in the layout): typed in the sidebar, sent with Enter, to a group that is waiting, in any session on the machine.
- **Agents asking for panes**: `agenttij` and its MCP server let an agent list the groups, add a pane to its own, open a group (in a worktree, if asked), show a pane, read one, wait on a group's agent, and close what it opened; parked unless asked to show. A Claude Code plugin carries the tools, the status hooks, and skills for using them and for delegating a task to a second agent.
- **A harness and e2e scenarios**: sealed Zellij sessions driven by real keystrokes, reading what the sidebar draws, run in CI against the Zellij the plugin is built for.

## Open

- **Another session's agent in the workspace slot.**
  A live view can take input as well as show (`set_live_view_input`), so a pane of another session could be worked in from this one rather than switched to.
  Unbuilt: the slot is a real pane today, and a group whose head lives elsewhere changes what `v`, `a` and closing mean.

## A suite, if the pieces stay honest

The state directory is already a protocol, and more than one reader uses it: the sidebar, the controller, the palette, the bar.
They must not each pay for the poll.
A sidebar piping its snapshot to the others was written and taken out, on purpose: `pipe_message_to_plugin` needs `MessageAndLaunchOtherPlugins`, Zellij rewrote `permissions.kdl` without it on every run, and the send stayed denied - the same silent failure a user who never sees the prompt would get.
Against that, the feed saves one `cat` per second in the bar: about 4ms, measured.
Each piece reads the state files itself until a third and fourth reader appear, and then the permission is granted before any session starts.

## Not doing

- **A project in a tab of its own.**
  One sidebar per session runs the groups, the slot and the session's saved file, so a project moved to another tab needs either a second sidebar fighting over all three or a tab with no slot, every parked pane on screen at once.
  Nothing it would buy has been missed.
- **Moving a pane across sessions.**
  No API, and faking it with a second process pretending to be the same agent is a lie the sidebar would then have to maintain.
  Mirroring one is a live view, above.
- **A knob for anything a layout can express.**
- **Sorting by recency.**
  Groups must not move under the cursor.
- **Dependencies in `core`.**
  They are the reason `cargo test` runs without a WASM host.
