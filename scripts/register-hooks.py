#!/usr/bin/env python3
"""Register (or remove) agenttij's Claude Code hooks in a settings.json.

Kept separate from install.sh so it can be exercised against a copy of a real
settings file - it edits a file the user cares about, and other tools keep
their hooks in there too.

`plugin` prints the same hooks as the Claude Code plugin carries them, which is
what plugins/agenttij/hooks/hooks.json is generated from: one table of events
for both ways of installing them.

usage: register-hooks.py <install|uninstall> <settings.json> [hook-path]
       register-hooks.py plugin > plugins/agenttij/hooks/hooks.json
"""

import json
import re
import subprocess
import sys

# The state each hook event reports, and which of the event's kinds do.
#
# SubagentStop is deliberately absent: it can fire after the main turn has
# already ended, which would revive an idle pane.
#
# Notification only where something waits on an answer: it also says that you
# have not typed for a minute, which turned every finished agent into a blocked
# one, and that a login went through.
#
# Nothing fires when a permission prompt is answered (measured, 2.1.358). What
# comes next is the end of that round of tools, or Interrupt when it was Esc -
# which no Stop follows, so the pane used to stay as it was until the next prompt.
EVENTS = {
    "SessionStart": ("idle", "*"),
    "UserPromptSubmit": ("running", "*"),
    "PermissionRequest": ("asks", "*"),
    "Notification": (
        "needs-input",
        "permission_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input",
    ),
    "PostToolBatch": ("resumed", "*"),
    "Interrupt": ("idle", "*"),
    "Stop": ("done", "*"),
    "SessionEnd": ("gone", "*"),
}

# An event Claude Code does not know used to cost the whole settings file
# (before 2.1.101), and still costs a dialog as it starts. Interrupt is the
# newest of these.
NEWER = {"PermissionRequest", "PostToolBatch", "Interrupt"}
NEWER_SINCE = (2, 1, 335)

MARKER = "agenttij-state.sh"

# What Claude Code resumes a conversation with; the hook appends the session id
# it is handed on stdin, so the pane comes back in that conversation.
RESUME = "'claude --resume'"


def is_ours(entry):
    return any(MARKER in hook.get("command", "") for hook in entry.get("hooks", []))


def entries(command, version=NEWER_SINCE):
    return {
        event: [
            {
                "matcher": matcher,
                "hooks": [{"type": "command", "command": command(state), "timeout": 5}],
            }
        ]
        for event, (state, matcher) in EVENTS.items()
        if version >= NEWER_SINCE or event not in NEWER
    }


def claude_version():
    """The Claude Code installed here; the oldest there is when it will not say."""
    try:
        said = subprocess.run(["claude", "--version"], capture_output=True, text=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired):
        return (0,)
    found = re.match(r"(\d+)\.(\d+)\.(\d+)", said.stdout)
    return tuple(map(int, found.groups())) if found else (0,)


def register(settings, hook_path, install):
    hooks = settings.setdefault("hooks", {})

    # Drop our own entries first, so re-running upgrades instead of
    # duplicating. Other tools' hooks are matched on nothing and left alone.
    for event in list(hooks):
        hooks[event] = [entry for entry in hooks[event] if not is_ours(entry)]
        if not hooks[event]:
            del hooks[event]

    if install:
        ours = entries(lambda state: f"sh '{hook_path}' {state} {RESUME}", claude_version())
        for event, entry in ours.items():
            hooks.setdefault(event, []).extend(entry)

    if not hooks:
        settings.pop("hooks", None)
    return settings


def main(argv):
    if argv[1:] == ["plugin"]:
        hooks = entries(
            lambda state: f'sh "${{CLAUDE_PLUGIN_ROOT}}/hooks/{MARKER}" {state} {RESUME}'
        )
        print(json.dumps({"hooks": hooks}, indent=2))
        return
    if len(argv) < 3 or argv[1] not in ("install", "uninstall"):
        sys.exit(__doc__)

    mode, path = argv[1], argv[2]
    hook_path = argv[3] if len(argv) > 3 else ""

    try:
        with open(path) as handle:
            settings = json.load(handle)
    except FileNotFoundError:
        settings = {}

    settings = register(settings, hook_path, install=mode == "install")

    with open(path, "w") as handle:
        json.dump(settings, handle, indent=2)
        handle.write("\n")


if __name__ == "__main__":
    main(sys.argv)
