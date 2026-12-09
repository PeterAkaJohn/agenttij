#!/bin/sh
# agenttij: report this pane's agent state to the sidebar.
# usage: agenttij-state.sh <idle|running|needs-input|done|gone> [resume]
#
# `resume` is how this agent picks a conversation back up, `claude --resume`
# say: given one, the session id the agent passes on stdin is appended to it and
# the pane comes back as that after a reboot, rather than as a new conversation.
#
# Never fails loudly: a broken hook must not disturb the agent it reports on.

s="${1:-}"
j=$(cat 2>/dev/null) || j="" # read all of stdin, so the agent never blocks on us

[ -n "$s" ] || exit 0
[ -n "${ZELLIJ_SESSION_NAME:-}" ] || exit 0
[ -n "${ZELLIJ_PANE_ID:-}" ] || exit 0

d=/tmp/agenttij
f="$d/$ZELLIJ_SESSION_NAME.$ZELLIJ_PANE_ID.state"

if [ "$s" = gone ]; then
    rm -f "$f" "${f%.state}.seen"
    # Or the shell left behind comes back as the agent that has just exited.
    [ -n "${2:-}" ] && zellij action set-resurrect-command --clear >/dev/null 2>&1 </dev/null &
    exit 0
fi

w="${CLAUDE_PROJECT_DIR:-$PWD}"

# Parameter expansion rather than a JSON parser: two fields, and no process.
# Only a conversation with something saved can be resumed: an agent nobody has
# typed into has an id already, and `--resume` with it fails.
u=""
case $j in
*'"session_id"'*'"transcript_path"'* | *'"transcript_path"'*'"session_id"'*)
    i=${j#*'"session_id"'}
    i=${i#*\"}
    i=${i%%\"*}
    t=${j#*'"transcript_path"'}
    t=${t#*\"}
    t=${t%%\"*}
    case $i in '' | *[!A-Za-z0-9-]*) ;; *) [ -n "${2:-}" ] && [ -s "$t" ] && u="$2 $i" ;; esac
    ;;
esac

# The project this belongs to, resolved here because the sidebar cannot: it
# would need a git call per group per tick, and it redraws every second.
#
# A `.agenttij` file above us wins: two repositories that are one project — a
# front end and a back end — have no shared git root to be found, so this is the
# only way the filesystem can say they belong together. Its first line is the
# name; an empty file means "named after this directory". Walking up uses shell
# expansion rather than `dirname` so it costs no processes.
r=""
p="$w"
while [ -n "$p" ]; do
    if [ -f "$p/.agenttij" ]; then
        IFS= read -r r <"$p/.agenttij" || r=""
        r=$(printf '%s' "$r" | tr -d '[:cntrl:]')
        [ -n "$r" ] || r=${p##*/}
        break
    fi
    p=${p%/*}
done
# The repository a worktree belongs to, not the worktree: its common git
# directory is the main checkout's `.git`. A submodule's is not, so it keeps its
# own top level. The same answer as the plugin's, which resolves plain panes.
if [ -z "$r" ]; then
    c=$(git -C "$w" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)
    case $c in
    */.git) r=${c%/.git} ;;
    *) r=$(git -C "$w" rev-parse --show-toplevel 2>/dev/null) || r="$w" ;;
    esac
fi

# What the agent left uncommitted, counted once when it finishes: the one moment
# the number means "this is what there is to review". New files count too - they
# are added, intent-to-add only, to a copy of the index, so the real one is never
# touched. Outside a repository, or with git before 2.31 (`--path-format`), there
# is no number.
c=""
if [ "$s" = done ] &&
    i=$(git -C "$w" rev-parse --path-format=absolute --git-path index 2>/dev/null) &&
    t=$(mktemp 2>/dev/null); then
    cp "$i" "$t" 2>/dev/null
    GIT_INDEX_FILE=$t git -C "$w" add -N :/ 2>/dev/null
    c=$(GIT_INDEX_FILE=$t git -C "$w" diff HEAD --shortstat 2>/dev/null | awk '
        { for (n = 2; n <= NF; n++) {
            if ($n ~ /^insertion/) a = $(n - 1)
            if ($n ~ /^deletion/) e = $(n - 1)
        } }
        END { if (a + e) printf "+%d-%d", a, e }')
    rm -f "$t"
fi

# Zellij saves the pane on screen with what it should run when the session comes
# back (0.46). Once per conversation, which the last line says: `zellij` is a
# process and a socket, and this runs on every prompt.
if [ -n "$u" ]; then
    o=""
    [ -r "$f" ] && IFS= read -r o <"$f"
    case $o in
    *"	$u") ;;
    *) zellij action set-resurrect-command --cwd "$w" -- $u >/dev/null 2>&1 </dev/null & ;;
    esac
fi

# The seventh field is left empty: it was the host, and a plugin from before
# would take anything there for one.
mkdir -p "$d" 2>/dev/null || exit 0
printf '%s\t%s\t%s\t%s\t%s\t%s\t\t%s\t%s\n' \
    "$s" "$ZELLIJ_SESSION_NAME" "$ZELLIJ_PANE_ID" "$(date +%s)" \
    "$w" "$r" "$c" "$u" >"$f" 2>/dev/null

exit 0
