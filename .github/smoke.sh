#!/usr/bin/env bash
# Tries an installed copy of the program the way a new user and their AI
# agent first use it: the version, the list of jobs, the window drawn without
# a terminal, a job to wait on, and the skills put in and taken out again.
# The home folder is a throw-away one; nothing of the computer's own is read
# or changed.
#
#   bash .github/smoke.sh <the installed program>
set -eu
vitals="$1"
work="$(mktemp -d)"
trap 'rm -rf "$work" || true' EXIT
fail() {
    echo "FAIL: $*" >&2
    exit 1
}
# The folder as the system itself writes it (C:/... on Windows).
home="$(cd "$work" && (pwd -W 2> /dev/null || pwd))"
export HOME="$home" USERPROFILE="$home" LOCALAPPDATA="$home" XDG_DATA_HOME="$home/data"

"$vitals" --version

echo "== the list, as text and as JSON"
"$vitals" list > "$work/list.txt" || fail "vitals list failed"
"$vitals" list --json > "$work/list.json" || fail "vitals list --json failed"
grep -q '"agents"' "$work/list.json" || fail "the JSON has no agents field: $(head -c 300 "$work/list.json")"

echo "== the window, drawn without a terminal"
"$vitals" snapshot --demo --width 100 --height 30 > "$work/window.txt"
grep -q "SESSION / JOB" "$work/window.txt" || fail "the window was not drawn"
"$vitals" savings --demo --checks 2 --json > "$work/savings.json" || fail "savings comparison failed"
grep -q '"fewer_polls":1' "$work/savings.json" || fail "incorrect savings comparison"
# With no terminal it says so, and does not hang.
if "$vitals" < /dev/null > "$work/notty.txt" 2>&1; then
    fail "the window started without a terminal"
fi
grep -q "needs a terminal" "$work/notty.txt" || fail "no word about the terminal: $(cat "$work/notty.txt")"

echo "== a job nobody started is not found, and says so"
set +e
"$vitals" wait no-such-job-here --timeout 5s > /dev/null 2> "$work/wait.txt"
code=$?
set -e
[ "$code" = 3 ] || fail "vitals wait gave $code for a job that is not there (want 3)"
grep -q "no job matches" "$work/wait.txt" || fail "no word about the missing job"

echo "== the skills, put in and taken out"
mkdir -p "$work/.claude" "$work/.codex"
"$vitals" setup
for skill in vitals-wait vitals-check vitals-fix vitals-install; do
    [ -f "$work/.claude/skills/$skill/SKILL.md" ] || fail "Claude Code did not get $skill"
    [ -f "$work/.agents/skills/$skill/SKILL.md" ] || fail "Codex did not get $skill"
done
"$vitals" setup --undo
[ ! -e "$work/.claude/skills/vitals-wait" ] || fail "setup --undo left vitals-wait behind"

echo "OK"
