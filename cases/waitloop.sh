# A wait loop that can never end (Claude Code issue #117681: a subagent
# finished, but its two `while pgrep -f ...; do sleep 5; done` loops ran on
# for 21 hours, because pgrep found the loop's own shell). This one waits
# for a file nobody makes; to Vitals it is the same: a loop that only
# sleeps and checks, for ever. Have a subagent start it and finish.
echo "waiting for the tests to finish..."
until [ -e "${TMPDIR:-/tmp}/vitals-case-never-made" ]; do
  sleep 5
done
echo "tests finished"
