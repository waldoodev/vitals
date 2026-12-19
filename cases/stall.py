"""A job that stalls and never says so (Claude Code issue #105706: a
15-minute job stalled for 13 hours with no notice).

It captures "frames" for 20 seconds, then waits for a helper program that
froze. It has no timeout, so it waits for ever: no output, no processor,
no disk. The agent keeps showing it as running.
"""
import subprocess
import sys
import time

for frame in range(1, 41):
    print(f"capturing frame {frame}/40", flush=True)
    time.sleep(0.5)
print("frames done, assembling the video...", flush=True)
# The helper freezes, the way the browser froze in the report.
subprocess.run([sys.executable, "-c", "import time; time.sleep(10**9)"])
print("video ready", flush=True)
