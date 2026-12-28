#!/bin/sh
# agenttij: report this pane's agent state to the sidebar.
# usage: agenttij-state.sh <idle|running|needs-input|done|gone|asks|resumed> [resume]
#
# `asks` and `resumed` are not states. A question goes from asked to answered
# with nothing to say the second, so `asks` notes which of a conversation's
# agents is asking, and `resumed` - after every round of tools - puts a pane that
# was waiting back to running once that agent has gone on.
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
b="$d/$ZELLIJ_SESSION_NAME.$ZELLIJ_PANE_ID"
f="$b.state"

if [ "$s" = gone ]; then
    rm -f "$f" "$b.seen" "$b.asks" "${TMPDIR:-/tmp}/agenttij-told/${b##*/}".*
    # Or the shell left behind comes back as the agent that has just exited.
    [ -n "${2:-}" ] && zellij action set-resurrect-command --clear >/dev/null 2>&1 </dev/null &
    exit 0
fi

o=""
[ -r "$f" ] && IFS= read -r o <"$f"
case $s in
asks | resumed)
    # Every round of tools ends here, on two tests, unless something was asked.
    case $s$o in
    asks* | resumedneeds-input*) ;;
    *) [ -e "$b.asks" ] || exit 0 ;;
    esac
    # A subagent has an id and the conversation itself has none. They run at
    # once: one of them going on says nothing about a question another asked.
    a=""
    case $j in *'"agent_id"'*)
        a=${j#*'"agent_id"'}
        a=${a#*\"}
        a=${a%%\"*}
        ;;
    esac
    if [ "$s" = asks ]; then
        mkdir -p "$d" 2>/dev/null && printf '%s\n' "$a" >"$b.asks" 2>/dev/null
        exit 0
    fi
    if [ -r "$b.asks" ]; then
        IFS= read -r p <"$b.asks"
        [ "$p" = "$a" ] || exit 0
        rm -f "$b.asks"
    fi
    case $o in needs-input*) s=running ;; *) exit 0 ;; esac
    ;;
idle | running)
    # A subagent interrupted is not the conversation interrupted.
    case $s$j in idle*'"agent_id"'*) exit 0 ;; esac
    # Not on `done`: a subagent in the background asks after the turn has ended.
    [ -e "$b.asks" ] && rm -f "$b.asks"
    ;;
esac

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

# Zellij saves the pane on screen with what it should run when the session comes
# back (0.46). Once per conversation, which the last line says: `zellij` is a
# process and a socket, and this runs on every prompt.
if [ -n "$u" ]; then
    case $o in
    *"	$u") ;;
    *) zellij action set-resurrect-command --cwd "$w" -- $u >/dev/null 2>&1 </dev/null & ;;
    esac
fi

# The seventh field is left empty: it was the host, and a plugin from before
# would take anything there for one.
mkdir -p "$d" 2>/dev/null || exit 0
n=$(date +%s)
line() {
    printf '%s\t%s\t%s\t%s\t%s\t%s\t\t%s\t%s\n' \
        "$s" "$ZELLIJ_SESSION_NAME" "$ZELLIJ_PANE_ID" "$n" "$w" "$r" "$1" "$u"
}
line "" >"$f" 2>/dev/null

# What the agent left uncommitted, counted once when it finishes: the one moment
# the number means "this is what there is to review". New files count too - they
# are added, intent-to-add only, to a copy of the index, so the real one is never
# touched. Outside a repository, or with git before 2.31 (`--path-format`), there
# is no number.
#
# After the report and in the background: in a big repository this takes longer
# than the hook is given, and an agent killed before it reported stayed running.
# Added only to the line written above - by then there may be a newer one.
if [ "$s" = done ]; then
    (
        i=$(git -C "$w" rev-parse --path-format=absolute --git-path index) || exit
        t=$(mktemp) || exit
        cp "$i" "$t"
        GIT_INDEX_FILE=$t git -C "$w" add -N :/
        c=$(GIT_INDEX_FILE=$t git -C "$w" diff HEAD --shortstat | awk '
            { for (n = 2; n <= NF; n++) {
                if ($n ~ /^insertion/) a = $(n - 1)
                if ($n ~ /^deletion/) e = $(n - 1)
            } }
            END { if (a + e) printf "+%d-%d", a, e }')
        rm -f "$t"
        o=""
        IFS= read -r o <"$f"
        [ -n "$c" ] && [ "$o" = "$(line "")" ] && line "$c" >"$f"
    ) >/dev/null 2>&1 </dev/null &
fi

exit 0
