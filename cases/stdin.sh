# A background command that reads the keyboard waits for ever (Claude Code
# issue #79175: the task showed "running" for 17h 45m, its output stopped
# at STEP1). This is the reproduction from that issue.
echo "STEP1"
cat >> /dev/null
echo "STEP2 reached"
